//! `<keep>` in a flowing layout: objects tied to their neighbours (`next`, `previous`) move on
//! together, and subforms kept `intact` move whole (XFA 3.3 pp. 291–292, 311–314, 357–359).

use super::*;
use crate::model::Rect;

/// Every piece of the widget at `som`: its page and rectangle.
fn widget_pieces(form: &Form, som: &str) -> Vec<(usize, Rect)> {
    let on =
        |p: &Page| p.items.iter().filter_map(|i| if let Item::Widget(w) = i { (w.som == som).then_some(w.rect) } else { None }).collect::<Vec<_>>();
    form.pages.iter().enumerate().flat_map(|(i, p)| on(p).into_iter().map(move |r| (i, r))).collect()
}

/// A form laying `body` out top to bottom on pages of one 720pt content area, or of two 340pt
/// ones stacked (`two_areas`).
fn kept_form(body: &str, two_areas: bool) -> Form {
    let areas = if two_areas {
        r#"<contentArea x="36pt" y="36pt" w="540pt" h="340pt"/><contentArea x="36pt" y="400pt" w="540pt" h="340pt"/>"#
    } else {
        r#"<contentArea x="36pt" y="36pt" w="540pt" h="720pt"/>"#
    };
    form_in(areas, body)
}

/// The template laying `body` out top to bottom on pages of the content areas `areas`.
fn form_xml(areas: &str, body: &str) -> String {
    format!(
        r#"<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/">
<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/"><subform name="form" layout="tb">
 <pageSet><pageArea name="p"><occur max="-1"/>{areas}<medium short="612pt" long="792pt"/></pageArea></pageSet>
{body}
</subform></template></xdp:xdp>"#
    )
}

fn form_in(areas: &str, body: &str) -> Form {
    match layout_xml(&form_xml(areas, body)) {
        Ok(form) => form,
        Err(e) => panic!("layout failed: {e:?}"),
    }
}

/// A 200pt-wide field `h` points tall, with `keep` inside it.
fn field(name: &str, h: u32, keep: &str) -> String {
    format!(r#"<field name="{name}" w="200pt" h="{h}pt"><ui><textEdit/></ui>{keep}</field>"#)
}

/// The page and rectangle of the widget at `som` (below `form[0].`).
fn at(form: &Form, som: &str) -> (usize, Rect) {
    match widget_pieces(form, &format!("form[0].{som}")).first() {
        Some(&p) => p,
        None => panic!("{som} not laid out"),
    }
}

fn page(form: &Form, som: &str) -> usize {
    at(form, som).0
}

#[test]
fn a_field_kept_with_the_next_moves_on_with_it() {
    for (k2, k3) in [(r#"<keep next="contentArea"/>"#, ""), ("", r#"<keep previous="contentArea"/>"#)] {
        let form = kept_form(&[field("a1", 400, ""), field("a2", 250, k2), field("a3", 200, k3)].concat(), false);
        assert_eq!(page(&form, "a2[0]"), page(&form, "a3[0]"), "{k2}{k3}");
        assert!(page(&form, "a1[0]") < page(&form, "a2[0]"), "{k2}{k3}");
    }
}

#[test]
fn a_run_taller_than_a_content_area_is_laid_as_it_comes() {
    let next = r#"<keep next="contentArea"/>"#;
    let form = kept_form(&[field("a1", 100, ""), field("a2", 400, next), field("a3", 400, "")].concat(), false);
    assert_eq!(page(&form, "a1[0]"), page(&form, "a2[0]"));
}

#[test]
fn a_page_break_wins_over_a_tie() {
    let next = r#"<keep next="contentArea"/>"#;
    let body = [
        field("a1", 400, ""),
        field("a2", 250, next),
        format!(r#"<subform name="s" layout="tb"><breakBefore targetType="pageArea"/>{}</subform>"#, field("a3", 200, "")),
    ]
    .concat();
    let form = kept_form(&body, false);
    assert_eq!(page(&form, "a1[0]"), page(&form, "a2[0]"));
    assert!(page(&form, "a2[0]") < page(&form, "s[0].a3[0]"));
}

#[test]
fn a_subform_kept_with_the_next_moves_on_with_it_but_its_children_tie_only_inside() {
    let next = r#"<keep next="contentArea"/>"#;
    let s = |keep: &str, inner: &str| format!(r#"<subform name="s" layout="tb">{keep}{}{}</subform>"#, field("b1", 100, ""), field("b2", 250, inner));
    // The subform's own keep ties it to the field after it.
    let form = kept_form(&[field("a1", 300, ""), s(next, ""), field("a3", 200, "")].concat(), false);
    assert_eq!(page(&form, "s[0].b1[0]"), page(&form, "a3[0]"));
    assert!(page(&form, "a1[0]") < page(&form, "s[0].b1[0]"));
    // Its last child's keep has no sibling after it to hold to.
    let form = kept_form(&[field("a1", 300, ""), s("", next), field("a3", 200, "")].concat(), false);
    assert_eq!(page(&form, "a1[0]"), page(&form, "s[0].b2[0]"));
    assert!(page(&form, "s[0].b2[0]") < page(&form, "a3[0]"));
}

#[test]
fn instances_of_a_kept_subform_stay_together() {
    let item = format!(r#"<subform name="item" layout="tb"><occur min="3" max="3"/><keep next="contentArea"/>{}</subform>"#, field("f", 100, ""));
    let form = kept_form(&[field("p", 500, ""), item].concat(), false);
    let pages: Vec<usize> = (0..3).map(|i| page(&form, &format!("item[{i}].f[0]"))).collect();
    assert!(pages.iter().all(|&p| p == pages[0]) && page(&form, "p[0]") < pages[0], "{pages:?}");
}

#[test]
fn a_tie_passes_through_a_subform_set() {
    let set = format!(
        r#"<subformSet name="set" relation="ordered"><subform name="s" layout="tb"><keep next="contentArea"/>{}</subform></subformSet>"#,
        field("a2", 250, "")
    );
    let form = kept_form(&[field("a1", 400, ""), set, field("a3", 200, "")].concat(), false);
    let a2 = form.pages.iter().position(|p| p.items.iter().any(|i| matches!(i, Item::Widget(w) if w.som.ends_with(".s[0].a2[0]"))));
    assert_eq!(a2, Some(page(&form, "a3[0]")));
    assert!(Some(page(&form, "a1[0]")) < a2);
}

#[test]
fn a_table_row_kept_with_the_next_moves_on_with_it() {
    let row = |name: &str, h: u32, keep: &str| format!(r#"<subform name="{name}" layout="row">{keep}{}</subform>"#, field("c", h, ""));
    let table = format!(
        r#"<subform name="t" layout="table" columnWidths="200pt">{}{}{}</subform>"#,
        row("r1", 400, ""),
        row("r2", 250, r#"<keep next="contentArea"/>"#),
        row("r3", 200, "")
    );
    let form = kept_form(&table, false);
    assert_eq!(page(&form, "t[0].r2[0].c[0]"), page(&form, "t[0].r3[0].c[0]"));
    assert!(page(&form, "t[0].r1[0].c[0]") < page(&form, "t[0].r2[0].c[0]"));
}

#[test]
fn a_page_tie_keeps_to_one_page_but_not_one_content_area() {
    let body = [field("a1", 300, ""), field("a2", 300, r#"<keep next="pageArea"/>"#), field("a3", 300, "")].concat();
    let form = kept_form(&body, true);
    let ((p2, r2), (p3, r3)) = (at(&form, "a2[0]"), at(&form, "a3[0]"));
    assert_eq!(p2, p3);
    assert!(page(&form, "a1[0]") < p2 && r2.y != r3.y);
}

#[test]
fn a_subform_kept_intact_moves_whole() {
    let s = |intact: &str| {
        format!(r#"<subform name="s" layout="tb"><keep intact="{intact}"/>{}{}</subform>"#, field("f1", 250, ""), field("f2", 250, ""))
    };
    let form = kept_form(&[field("p", 300, ""), s("contentArea")].concat(), false);
    assert_eq!(page(&form, "s[0].f1[0]"), page(&form, "s[0].f2[0]"));
    assert!(page(&form, "p[0]") < page(&form, "s[0].f1[0]"));
    // `none` lets a break split it.
    let form = kept_form(&[field("p", 300, ""), s("none")].concat(), false);
    assert!(page(&form, "s[0].f1[0]") < page(&form, "s[0].f2[0]"));
}

#[test]
fn a_page_break_inside_a_subform_kept_intact_is_made_unless_intact_is_picked_to_win() {
    // `p`, then `s` kept intact: `f1`, and `f2` in a child asking for a new page (in a set or not).
    let tall_xml = |in_set: bool, p: u32, f2: u32| {
        let c = format!(r#"<subform name="c" layout="tb"><breakBefore targetType="pageArea"/>{}</subform>"#, field("f2", f2, ""));
        let c = if in_set { format!("<subformSet>{c}</subformSet>") } else { c };
        let s = format!(r#"<subform name="s" layout="tb"><keep intact="contentArea"/>{}{c}</subform>"#, field("f1", 250, ""));
        form_xml(r#"<contentArea x="36pt" y="36pt" w="540pt" h="720pt"/>"#, &[field("p", p, ""), s].concat())
    };
    let xml = |in_set: bool| tall_xml(in_set, 300, 250);
    let laid = |xml: String, opts: KeepOptions| {
        let (tpl, _) = parse(&xml).unwrap_or_else(|e| panic!("parse failed: {e:?}"));
        layout_with_keep_options(&tpl, None, None, opts).unwrap_or_else(|e| panic!("layout failed: {e:?}"))
    };
    let with = |in_set: bool, opts: KeepOptions| laid(xml(in_set), opts);
    for in_set in [false, true] {
        // The default: the break is made, so `s` is not moved on whole and `f2` starts a page.
        let form = with(in_set, KeepOptions::default());
        assert_eq!(page(&form, "p[0]"), page(&form, "s[0].f1[0]"), "set {in_set}");
        assert!(page(&form, "s[0].f1[0]") < page(&form, "s[0].c[0].f2[0]"), "set {in_set}");
        // `intact` picked to win: `s` moves on whole, the break inside it not made.
        let form = with(in_set, KeepOptions::default().with_break_in_intact(BreakInIntact::Intact));
        assert!(page(&form, "p[0]") < page(&form, "s[0].f1[0]"), "set {in_set}");
        assert_eq!(page(&form, "s[0].f1[0]"), page(&form, "s[0].c[0].f2[0]"), "set {in_set}");
        // Taller than an area, it is not first moved to an empty one either: it splits at the break.
        let form = laid(tall_xml(in_set, 100, 700), KeepOptions::default());
        assert_eq!(page(&form, "p[0]"), page(&form, "s[0].f1[0]"), "tall, set {in_set}");
    }
}

#[test]
fn a_subform_kept_intact_but_taller_than_an_area_starts_in_an_empty_one() {
    let s = format!(r#"<subform name="s" layout="tb"><keep intact="contentArea"/>{}{}</subform>"#, field("f1", 400, ""), field("f2", 400, ""));
    let form = kept_form(&[field("p", 100, ""), s].concat(), false);
    assert!(page(&form, "p[0]") < page(&form, "s[0].f1[0]"));
}

#[test]
fn a_table_kept_intact_lays_every_instance_of_a_repeating_subform_in_it() {
    let block = format!(r#"<subform name="blk" layout="tb"><occur min="3" max="3"/>{}</subform>"#, field("f", 100, ""));
    let table = format!(r#"<subform name="t" layout="table" columnWidths="200pt"><keep intact="contentArea"/>{block}</subform>"#);
    let form = kept_form(&[table, field("after", 50, "")].concat(), false);
    let ys: Vec<f64> = (0..3).map(|i| at(&form, &format!("t[0].blk[{i}].f[0]")).1.y).collect();
    // One under another, none missing, and what follows the table starts below the last.
    assert!(ys[0] < ys[1] && ys[1] < ys[2], "{ys:?}");
    assert!(at(&form, "after[0]").1.y >= ys[2] + 100.0 - 0.01, "{ys:?}");
}

#[test]
fn a_table_kept_intact_but_taller_than_an_area_repeats_its_header() {
    let row = |name: &str, h: u32| format!(r#"<subform name="{name}" layout="row">{}</subform>"#, field("c", h, ""));
    let table = format!(
        r#"<subform name="t" layout="table" columnWidths="200pt"><keep intact="contentArea"/><overflow leader="hd"/>{}{}{}{}</subform>"#,
        row("hd", 50),
        row("r1", 400),
        row("r2", 400),
        row("r3", 400)
    );
    let form = kept_form(&table, false);
    assert!(form.pages.len() >= 2);
    let header_pages: Vec<usize> = widget_pieces(&form, "form[0].t[0].hd[0].c[0]").iter().map(|p| p.0).collect();
    assert!(header_pages.len() >= 2 && header_pages[0] != header_pages[1], "{header_pages:?}");
}

#[test]
fn a_fixed_height_subform_kept_intact_with_a_page_break_inside_starts_in_an_empty_area() {
    // A fixed height lays `s` as one block, so the break inside it is never made: it is kept
    // intact, and, taller than the area, starts in an empty one. Its own `breakAfter` flows it
    // as a subform, where the keep is applied.
    let c = format!(r#"<subform name="c" layout="tb"><breakBefore targetType="pageArea"/>{}</subform>"#, field("f2", 100, ""));
    let s = format!(
        r#"<subform name="s" layout="tb" h="800pt"><keep intact="contentArea"/><breakAfter targetType="pageArea"/>{}{c}</subform>"#,
        field("f1", 100, "")
    );
    let form = kept_form(&[field("p", 100, ""), s].concat(), false);
    assert!(page(&form, "p[0]") < page(&form, "s[0].f1[0]"));
    assert_eq!(page(&form, "s[0].f1[0]"), page(&form, "s[0].c[0].f2[0]"));
}

#[test]
fn a_subform_kept_intact_to_a_page_moves_to_the_next_page_and_may_split_there() {
    let s = format!(r#"<subform name="s" layout="tb"><keep intact="pageArea"/>{}{}</subform>"#, field("f1", 200, ""), field("f2", 200, ""));
    let form = kept_form(&[field("p", 300, ""), s].concat(), true);
    let ((p1, r1), (p2, r2)) = (at(&form, "s[0].f1[0]"), at(&form, "s[0].f2[0]"));
    assert_eq!(p1, p2);
    assert!(page(&form, "p[0]") < p1 && r1.y != r2.y);
}

#[test]
fn a_tiled_subform_kept_intact_moves_whole() {
    let tiles: String = (0..4).map(|i| field(&format!("t{i}"), 100, "")).collect();
    let s = |keep: &str| format!(r#"<subform name="s" layout="lr-tb" w="540pt">{keep}{tiles}</subform>"#);
    let form = kept_form(&[field("p", 600, ""), s(r#"<keep intact="contentArea"/>"#)].concat(), false);
    assert_eq!(page(&form, "s[0].t0[0]"), page(&form, "s[0].t3[0]"));
    assert!(page(&form, "p[0]") < page(&form, "s[0].t0[0]"));
}

#[test]
fn a_run_moves_on_only_when_it_fits_after_the_repeated_header() {
    let row = |name: &str, h: u32, keep: &str| format!(r#"<subform name="{name}" layout="row">{keep}{}</subform>"#, field("c", h, ""));
    let table = format!(
        r#"<subform name="t" layout="table" columnWidths="200pt"><overflow leader="hd"/>{}{}{}</subform>"#,
        row("hd", 150, ""),
        row("r1", 300, r#"<keep next="contentArea"/>"#),
        row("r2", 300, "")
    );
    let form = kept_form(&table, false);
    // The header and the run (750pt) don't fit one 720pt area together: laid as they come.
    assert_eq!(page(&form, "t[0].hd[0].c[0]"), page(&form, "t[0].r1[0].c[0]"));
    assert_eq!(form.pages.len(), 2);
}

#[test]
fn a_run_that_moves_on_is_laid_where_the_next_area_starts() {
    let areas = r#"<contentArea x="36pt" y="36pt" w="540pt" h="340pt"/><contentArea x="300pt" y="400pt" w="276pt" h="340pt"/>"#;
    let form = form_in(areas, &[field("a1", 200, ""), field("a2", 100, r#"<keep next="contentArea"/>"#), field("a3", 100, "")].concat());
    let ((_, r2), (_, r3)) = (at(&form, "a2[0]"), at(&form, "a3[0]"));
    assert!((r2.x - 300.0).abs() < 0.01 && (r3.x - 300.0).abs() < 0.01, "{r2:?} {r3:?}");
    assert!((r2.y - 400.0).abs() < 0.01, "{r2:?}");
}

#[test]
fn a_tie_stops_at_a_page_break_of_a_set() {
    let set = format!(
        r#"<subformSet name="set" relation="ordered"><breakBefore targetType="pageArea"/><subform name="s" layout="tb">{}</subform></subformSet>"#,
        field("a3", 200, "")
    );
    let form = kept_form(&[field("a1", 400, ""), field("a2", 250, r#"<keep next="contentArea"/>"#), set].concat(), false);
    assert_eq!(page(&form, "a1[0]"), page(&form, "a2[0]"));
}

#[test]
fn a_run_measured_through_nested_empty_sets_stops_quickly() {
    let occur = r#"<occur min="1000" max="1000" initial="1000"/>"#;
    let set =
        format!(r#"<subformSet name="s1">{occur}<subformSet name="s2">{occur}<subformSet name="s3">{occur}</subformSet></subformSet></subformSet>"#);
    let xml = form_xml(r#"<contentArea x="36pt" y="36pt" w="540pt" h="720pt"/>"#, &[field("p", 100, ""), field("a1", 100, ""), set].concat());
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(layout_xml(&xml).is_ok());
    });
    // A hang guard, the one timing this crate's tests assert: it fails only on a hang.
    if let Err(e) = rx.recv_timeout(std::time::Duration::from_secs(30)) {
        panic!("the layout didn't finish: {e:?}");
    }
}

#[test]
fn a_tie_stops_at_a_page_break_after_a_set() {
    let next = r#"<keep next="contentArea"/>"#;
    let set = format!(
        r#"<subformSet name="set" relation="ordered"><breakAfter targetType="pageArea"/><subform name="s" layout="tb">{next}{}</subform></subformSet>"#,
        field("a2", 100, "")
    );
    let body = [field("p", 100, ""), field("a1", 300, next), set, field("a3", 250, "")].concat();
    let form = kept_form(&body, false);
    // The run is a1 and the set (400pt), which fits after p: the field after the break isn't in it.
    assert_eq!(page(&form, "p[0]"), page(&form, "a1[0]"));
}

#[test]
fn a_table_row_run_that_moves_on_is_drawn_where_the_next_area_starts() {
    let areas = r#"<contentArea x="36pt" y="36pt" w="540pt" h="340pt"/><contentArea x="300pt" y="400pt" w="276pt" h="340pt"/>"#;
    let row = |name: &str, h: u32, keep: &str| format!(r#"<subform name="{name}" layout="row">{keep}{}</subform>"#, field("c", h, ""));
    let table = format!(
        r#"<subform name="t" layout="table" columnWidths="200pt">{}{}{}</subform>"#,
        row("r0", 200, ""),
        row("r1", 100, r#"<keep next="contentArea"/>"#),
        row("r2", 100, "")
    );
    let form = form_in(areas, &table);
    let ((_, r1), (_, r2)) = (at(&form, "t[0].r1[0].c[0]"), at(&form, "t[0].r2[0].c[0]"));
    assert!((r1.x - 300.0).abs() < 0.01 && (r2.x - 300.0).abs() < 0.01, "{r1:?} {r2:?}");
}

#[test]
fn walks_repeated_through_many_empty_sets_spend_the_layout_budget() {
    // 300 fields, each followed by 16 x 16 x 16 empty set instances: every field's walk visits
    // 4,368 of them, and so does laying the sets out. Counted together that passes the budget.
    let occur = r#"<occur min="16" max="16" initial="16"/>"#;
    let set = format!(r#"<subformSet>{occur}<subformSet>{occur}<subformSet>{occur}</subformSet></subformSet></subformSet>"#);
    let body: String = (0..300).map(|i| format!("{}{set}", field(&format!("a{i}"), 1, ""))).collect();
    let xml = form_xml(r#"<contentArea x="36pt" y="36pt" w="540pt" h="720pt"/>"#, &[field("p", 1, ""), body].concat());
    assert!(matches!(layout_xml(&xml), Err(XfaError::TooLarge(_))));
}

#[test]
fn a_run_that_moves_on_in_a_fixed_width_subform_keeps_the_subform_position() {
    // A fixed-width frame keeps its position in a new content area; a run that moves on in it
    // is laid there too, inside its left inset, not at the new area's x.
    let areas = r#"<contentArea x="36pt" y="36pt" w="540pt" h="340pt"/><contentArea x="300pt" y="400pt" w="276pt" h="340pt"/>"#;
    let inner = [field("a1", 200, ""), field("a2", 100, r#"<keep next="contentArea"/>"#), field("a3", 100, "")].concat();
    let body = format!(r#"<subform name="s" layout="tb" w="250pt"><margin leftInset="10pt"/>{inner}</subform>"#);
    let form = form_in(areas, &body);
    let ((_, r2), (_, r3)) = (at(&form, "s[0].a2[0]"), at(&form, "s[0].a3[0]"));
    assert!((r2.x - 46.0).abs() < 0.01 && (r3.x - 46.0).abs() < 0.01, "{r2:?} {r3:?}");
    assert!((r2.y - 400.0).abs() < 0.01, "{r2:?}");
}

#[test]
fn a_run_tied_in_a_content_area_is_fitted_to_the_area_it_moves_to() {
    let next = r#"<keep next="contentArea"/>"#;
    // A 200pt area, then a 500pt one: `a2` and `a3` (250pt) fit only the second, so they move
    // on together though they would not fit an empty area of the first's height.
    let short_first = r#"<contentArea x="36pt" y="36pt" w="540pt" h="200pt"/><contentArea x="36pt" y="250pt" w="540pt" h="500pt"/>"#;
    let form = form_in(short_first, &[field("a1", 20, ""), field("a2", 100, next), field("a3", 150, "")].concat());
    let ((p2, r2), (p3, r3)) = (at(&form, "a2[0]"), at(&form, "a3[0]"));
    assert_eq!(p2, p3);
    assert!((r2.y - 250.0).abs() < 0.01 && (r3.y - 350.0).abs() < 0.01, "{r2:?} {r3:?}");
    // A 500pt area, then a 200pt one: the run fits an empty first area but not the second, so
    // it is laid as it comes rather than moved into an area too short for it.
    let tall_first = r#"<contentArea x="36pt" y="36pt" w="540pt" h="500pt"/><contentArea x="36pt" y="550pt" w="540pt" h="200pt"/>"#;
    let form = form_in(tall_first, &[field("a1", 300, ""), field("a2", 100, next), field("a3", 150, "")].concat());
    let (p2, r2) = at(&form, "a2[0]");
    assert_eq!((p2, page(&form, "a1[0]")), (0, 0));
    assert!((r2.y - 336.0).abs() < 0.01, "{r2:?}");
}

/// A template whose first page comes from page area `first` (used once) and the rest from
/// `rest`, each one content area of the given height, laying `body` out top to bottom.
fn two_page_areas(first: u32, rest: u32, body: &str) -> Form {
    let xml = format!(
        r#"<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/">
<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/"><subform name="form" layout="tb">
 <pageSet>
  <pageArea name="one"><occur max="1"/><contentArea x="36pt" y="36pt" w="540pt" h="{first}pt"/><medium short="612pt" long="792pt"/></pageArea>
  <pageArea name="more"><occur max="-1"/><contentArea x="36pt" y="36pt" w="540pt" h="{rest}pt"/><medium short="612pt" long="792pt"/></pageArea>
 </pageSet>
{body}
</subform></template></xdp:xdp>"#
    );
    match layout_xml(&xml) {
        Ok(form) => form,
        Err(e) => panic!("layout failed: {e:?}"),
    }
}

#[test]
fn a_run_tied_to_a_page_is_fitted_to_the_page_area_it_moves_to() {
    let next = r#"<keep next="pageArea"/>"#;
    // A 200pt first page, then 700pt pages: the 250pt run moves to the second page together.
    let form = two_page_areas(200, 700, &[field("a1", 100, ""), field("a2", 50, next), field("a3", 200, "")].concat());
    assert_eq!((page(&form, "a1[0]"), page(&form, "a2[0]"), page(&form, "a3[0]")), (0, 1, 1));
    // A 700pt first page, then 200pt pages: the run doesn't fit the next page, so `a2` stays.
    let form = two_page_areas(700, 200, &[field("a1", 600, ""), field("a2", 50, next), field("a3", 200, "")].concat());
    assert_eq!(page(&form, "a2[0]"), 0);
}

#[test]
fn looking_for_page_breaks_inside_subforms_kept_intact_spends_the_layout_budget() {
    // 50 subforms kept intact, each inside the one before, each over a child with no instances
    // holding 1,500 flowing subforms, and a page break at the bottom: every level is laid once,
    // but each looks through all the levels below it for that break, and counted that passes
    // the budget.
    let inner: String = (0..1500).map(|_| r#"<subform layout="tb"/>"#).collect();
    let z = format!(r#"<subform name="z" layout="tb"><occur min="0" initial="0"/>{inner}</subform>"#);
    let mut body = format!(r#"<subform name="b" layout="tb"><breakBefore targetType="pageArea"/>{}</subform>"#, field("f", 1, ""));
    for _ in 0..50 {
        body = format!(r#"<subform name="l" layout="tb"><keep intact="contentArea"/>{z}{body}</subform>"#);
    }
    let xml = form_xml(r#"<contentArea x="36pt" y="36pt" w="540pt" h="720pt"/>"#, &body);
    assert!(matches!(layout_xml(&xml), Err(XfaError::TooLarge(_))));
}
