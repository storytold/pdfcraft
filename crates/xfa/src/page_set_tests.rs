//! Pages taken from page sets by ordered occurrence (XFA 3.3 pp. 296-302), and what a
//! `subformSet`'s `relation` keeps of its members (pp. 349-353).

use super::*;

fn xdp(page_set: &str, body: &str, data: &str) -> String {
    let datasets = if data.is_empty() {
        String::new()
    } else {
        format!(r#"<xfa:datasets xmlns:xfa="http://www.xfa.org/schema/xfa-data/1.0/"><xfa:data>{data}</xfa:data></xfa:datasets>"#)
    };
    format!(
        r#"<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/"><template xmlns="http://www.xfa.org/schema/xfa-template/3.3/">
<subform name="form" layout="tb">{page_set}{body}</subform></template>{datasets}</xdp:xdp>"#
    )
}

fn area(name: &str, occur: &str) -> String {
    format!(r#"<pageArea name="{name}">{occur}<contentArea x="0.5in" y="0.5in" w="7.5in" h="10in"/><medium short="8.5in" long="11in"/></pageArea>"#)
}

/// A page area of master content only: a title, no content area.
fn cover(name: &str, occur: &str) -> String {
    format!(
        r#"<pageArea name="{name}">{occur}<draw name="title" x="1in" y="1in" w="3in" h="0.5in"><value><text>Title</text></value></draw><medium short="8.5in" long="11in"/></pageArea>"#
    )
}

/// A section with one field `f{n}`, starting a new page when `brk`.
fn section(n: usize, brk: bool) -> String {
    let b = if brk { r#"<breakBefore targetType="pageArea" startNew="1"/>"# } else { "" };
    format!(r#"<subform name="s{n}" layout="tb">{b}<field name="f{n}" w="2in" h="0.3in"><ui><textEdit/></ui></field></subform>"#)
}

fn sections(n: usize) -> String {
    (0..n).map(|i| section(i, i > 0)).collect()
}

fn areas_of(form: &Form) -> Vec<String> {
    form.pages.iter().map(|p| p.area.clone().unwrap_or_default()).collect()
}

fn widgets(form: &Form) -> Vec<&Widget> {
    form.pages.iter().flat_map(|p| p.items.iter()).filter_map(|i| if let Item::Widget(w) = i { Some(w.as_ref()) } else { None }).collect()
}

fn ran_out(form: &Form) -> bool {
    form.warnings.iter().any(|w| w.contains("no more pages"))
}

#[test]
fn ordered_occurrence_takes_each_page_area_in_turn() {
    let ps = format!("<pageSet>{}{}</pageSet>", area("A", r#"<occur max="1"/>"#), area("B", ""));
    let form = layout_xml(&xdp(&ps, &sections(3), "")).unwrap();
    assert_eq!(areas_of(&form), ["A", "B", "B"]);
}

#[test]
fn a_nested_page_set_runs_to_its_own_occur_max_before_the_next_area() {
    let inner = format!(r#"<pageSet><occur max="2"/>{}{}</pageSet>"#, area("B", r#"<occur max="1"/>"#), area("C", r#"<occur max="1"/>"#));
    let ps = format!("<pageSet>{}{inner}{}</pageSet>", area("A", r#"<occur max="1"/>"#), area("D", ""));
    let form = layout_xml(&xdp(&ps, &sections(7), "")).unwrap();
    assert_eq!(areas_of(&form), ["A", "B", "C", "B", "C", "D", "D"]);
}

#[test]
fn a_page_set_repeats_until_its_own_occur_max_and_then_the_rest_is_left_out() {
    let ps = format!(r#"<pageSet><occur max="3"/>{}</pageSet>"#, area("P", r#"<occur max="1"/>"#));
    let form = layout_xml(&xdp(&ps, &sections(4), "")).unwrap();
    assert_eq!(form.pages.len(), 3, "{:?}", areas_of(&form));
    let names: Vec<&str> = widgets(&form).iter().map(|w| w.name.as_str()).collect();
    assert!(names.iter().all(|n| !n.contains("f3")), "the section past the last page is left out: {names:?}");
    assert!(ran_out(&form), "{:?}", form.warnings);
}

#[test]
fn page_sets_that_run_out_keep_the_pages_they_gave() {
    let ps = format!(r#"<pageSet><occur max="1"/>{}</pageSet>"#, area("P", r#"<occur max="1"/>"#));
    let form = layout_xml(&xdp(&ps, &(section(0, false) + &section(1, true) + &section(2, false)), "")).unwrap();
    assert_eq!(form.pages.len(), 1);
    assert_eq!(widgets(&form).len(), 1, "only the first page's field");
    assert_eq!(form.fields, 1);
    assert!(ran_out(&form), "{:?}", form.warnings);
}

#[test]
fn a_page_area_without_a_content_area_is_made_and_passed_over() {
    let ps =
        format!("<pageSet>{}{}{}</pageSet>", cover("cover", ""), area("body", r#"<occur max="1"/>"#), cover("back", r#"<occur min="1" max="1"/>"#));
    let form = layout_xml(&xdp(&ps, &section(0, false), "")).unwrap();
    assert_eq!(areas_of(&form), ["cover", "body", "back"], "the back page is added for its minimum");
    let on_body = form.pages.get(1).is_some_and(|p| p.items.iter().any(|i| matches!(i, Item::Widget(_))));
    assert!(on_body, "the field flows onto the body page");
    assert!(form.warnings.iter().any(|w| w.contains("no content area")), "{:?}", form.warnings);
}

/// A section with one field `f{n}` that starts on a page of area `target`.
fn section_on(n: usize, target: &str) -> String {
    format!(
        r##"<subform name="s{n}" layout="tb"><breakBefore targetType="pageArea" target="{target}" startNew="1"/><field name="f{n}" w="2in" h="0.3in"><ui><textEdit/></ui></field></subform>"##
    )
}

#[test]
fn minimums_are_padded_from_the_last_page_area_on_in_document_order() {
    let ps = format!(
        "<pageSet>{}{}{}</pageSet>",
        area("A", r#"<occur min="2"/>"#),
        area("B", r#"<occur min="3"/>"#),
        area("C", r#"<occur min="1" max="1"/>"#)
    );
    // The body ends on B after one page of A: B gets the two pages short of its minimum,
    // then C its one; A, behind the walk, gets none.
    let form = layout_xml(&xdp(&ps, &(section(0, false) + &section_on(1, "B")), "")).unwrap();
    assert_eq!(areas_of(&form), ["A", "B", "B", "B", "C"]);
}

#[test]
fn a_master_only_page_area_without_an_occur_max_is_made_once_each_run() {
    let ps = format!(r#"<pageSet><occur max="3"/>{}{}</pageSet>"#, cover("cover", ""), area("body", r#"<occur max="1"/>"#));
    let form = layout_xml(&xdp(&ps, &sections(3), "")).unwrap();
    assert_eq!(areas_of(&form), ["cover", "body", "cover", "body", "cover", "body"]);
    assert!(form.warnings.iter().any(|w| w.contains("no occur limit")), "{:?}", form.warnings);
}

#[test]
fn a_page_set_of_master_pages_only_without_an_occur_max_runs_once() {
    // XFA 3.3 p. 299: the inner set, of covers only, is taken as `occur max` 1.
    let ps = format!("<pageSet>{}<pageSet>{}</pageSet></pageSet>", area("body", r#"<occur max="1"/>"#), cover("cover", r#"<occur max="1"/>"#));
    let form = layout_xml(&xdp(&ps, &sections(2), "")).unwrap();
    assert_eq!(areas_of(&form), ["body", "cover", "body"]);
    assert_eq!(widgets(&form).len(), 2);
    assert!(!ran_out(&form), "{:?}", form.warnings);
    assert!(form.warnings.iter().any(|w| w.contains("runs once")), "{:?}", form.warnings);
}

#[test]
fn a_run_of_master_pages_stops_at_sixty_four() {
    let ps = format!("<pageSet>{}{}</pageSet>", area("body", r#"<occur max="1"/>"#), cover("cover", r#"<occur max="100"/>"#));
    let form = layout_xml(&xdp(&ps, &sections(2), "")).unwrap();
    let covers = areas_of(&form).iter().filter(|a| *a == "cover").count();
    assert_eq!((form.pages.len(), covers), (65, 64), "{:?}", areas_of(&form));
    assert!(ran_out(&form), "{:?}", form.warnings);
}

#[test]
fn a_page_set_with_no_content_area_anywhere_flows_over_its_whole_pages() {
    let ps = format!("<pageSet>{}</pageSet>", cover("P", ""));
    let form = layout_xml(&xdp(&ps, &sections(2), "")).unwrap();
    assert_eq!(areas_of(&form), ["P", "P"]);
    let tops: Vec<f64> = widgets(&form).iter().map(|w| w.rect.y).collect();
    assert_eq!(tops.len(), 2, "{:?}", form.warnings);
    assert!(form.warnings.is_empty(), "{:?}", form.warnings);
}

#[test]
fn a_break_naming_a_page_area_moves_the_walk_on_from_there() {
    let one = r#"<occur max="1"/>"#;
    let ps = format!("<pageSet>{}{}{}{}</pageSet>", area("A", one), area("B", one), area("C", one), area("D", ""));
    let body = section(0, false) + &section_on(1, "C") + &section(2, true) + &section(3, true);
    let form = layout_xml(&xdp(&ps, &body, "")).unwrap();
    assert_eq!(areas_of(&form), ["A", "C", "D", "D"]);
}

#[test]
fn a_break_that_replaces_the_empty_first_page_moves_the_walk_on_from_its_page_area() {
    let one = r#"<occur max="1"/>"#;
    let ps = format!("<pageSet>{}{}{}{}</pageSet>", area("A", one), area("B", one), area("C", one), area("D", ""));
    let to_c = r#"<subform name="s0" layout="tb"><breakBefore targetType="pageArea" target="C"/><field name="f0" w="2in" h="0.3in"><ui><textEdit/></ui></field></subform>"#;
    let body = to_c.to_owned() + &section(1, true);
    let form = layout_xml(&xdp(&ps, &body, "")).unwrap();
    // C replaces the empty first page of A, so the next untargeted page is D's, not B's.
    assert_eq!(areas_of(&form), ["C", "D"]);
}

#[test]
fn a_break_to_a_named_content_area_moves_the_walk_on_from_its_page_area() {
    let one = r#"<occur max="1"/>"#;
    let b = r#"<pageArea name="B"><occur max="1"/><contentArea name="b1" x="0.5in" y="0.5in" w="7.5in" h="10in"/><medium short="8.5in" long="11in"/></pageArea>"#;
    let ps = format!("<pageSet>{}{b}{}</pageSet>", area("A", one), area("C", ""));
    let to_b1 = r#"<subform name="s1" layout="tb"><breakBefore targetType="contentArea" target="b1"/><field name="f1" w="2in" h="0.3in"><ui><textEdit/></ui></field></subform>"#;
    let body = section(0, false) + to_b1 + &section(2, true);
    let form = layout_xml(&xdp(&ps, &body, "")).unwrap();
    // B's one page is used, so the next untargeted page is C's.
    assert_eq!(areas_of(&form), ["A", "B", "C"]);
}

#[test]
fn page_sets_that_ran_out_get_no_pages_for_minimums() {
    // A, behind the walk, is owed more pages than a form may have, but the page sets are out.
    let ps = format!(r#"<pageSet><occur max="1"/>{}{}</pageSet>"#, area("A", r#"<occur min="1000"/>"#), area("B", r#"<occur max="1"/>"#));
    let body = section(0, false) + &section_on(1, "B") + &section(2, true);
    let opts = LayoutOptions::default().with_page_minimums(PageMinimums::EveryArea);
    let (tpl, _) = crate::parse(&xdp(&ps, &body, "")).unwrap();
    let form = layout_with_options(&tpl, None, opts).unwrap();
    assert_eq!(areas_of(&form), ["A", "B"]);
    assert!(ran_out(&form), "{:?}", form.warnings);
}

/// Pages of `Overflow` taken by a subform of two tall fields, then a section on a new page.
fn after_overflow(page_set: &str) -> Form {
    let tall = |n: &str| format!(r#"<field name="{n}" w="2in" h="6in"><ui><textEdit/></ui></field>"#);
    let body = format!(
        r##"<subform name="ov" layout="tb"><overflow target="Overflow"/>{}{}{}</subform>{}"##,
        tall("a"),
        tall("b"),
        tall("c"),
        section(9, true)
    );
    layout_xml(&xdp(page_set, &body, "")).unwrap()
}

#[test]
fn the_walk_goes_back_after_an_overflow_target_only_if_the_target_moved_it() {
    // The target is the page area the walk is on: its pages count, and the walk goes on to D.
    let ps = format!("<pageSet>{}{}</pageSet>", area("Overflow", r#"<occur max="3"/>"#), area("D", ""));
    assert_eq!(areas_of(&after_overflow(&ps)), ["Overflow", "Overflow", "Overflow", "D"]);
    // The target ran out and the walk moved past it, to X: it stays there.
    let ps = format!("<pageSet>{}{}{}</pageSet>", area("Body", r#"<occur max="1"/>"#), area("Overflow", r#"<occur max="1"/>"#), area("X", ""));
    assert_eq!(areas_of(&after_overflow(&ps)), ["Body", "Overflow", "X", "X"]);
    // The target moved the walk from Body, past X: it goes back, and the next page is X.
    let ps = format!("<pageSet>{}{}{}</pageSet>", area("Body", r#"<occur max="1"/>"#), area("X", ""), area("Overflow", ""));
    assert_eq!(areas_of(&after_overflow(&ps)), ["Body", "Overflow", "Overflow", "X"]);
}

#[test]
fn minimums_can_be_padded_for_every_page_area_short_of_them() {
    let ps = format!(
        "<pageSet>{}{}{}</pageSet>",
        area("A", r#"<occur min="2"/>"#),
        area("B", r#"<occur min="3"/>"#),
        area("C", r#"<occur min="1" max="1"/>"#)
    );
    let (tpl, _) = crate::parse(&xdp(&ps, &(section(0, false) + &section_on(1, "B")), "")).unwrap();
    let opts = LayoutOptions::default().with_page_minimums(PageMinimums::EveryArea);
    let form = layout_with_options(&tpl, None, opts).unwrap();
    // A gets the page it is short of though the walk is past it, then B and C.
    assert_eq!(areas_of(&form), ["A", "B", "A", "B", "B", "C"]);
}

/// The areas `max` (a page set's `occur max`) gives one page area of `occur max` 1, over `n`
/// sections that each start a page.
fn runs_of(max: &str, n: usize) -> Form {
    let ps = format!(r#"<pageSet><occur max="{max}"/>{}</pageSet>"#, area("P", r#"<occur max="1"/>"#));
    layout_xml(&xdp(&ps, &sections(n), "")).unwrap()
}

#[test]
fn a_negative_page_set_occur_max_is_unbounded() {
    let form = runs_of("-1", 5);
    assert_eq!(form.pages.len(), 5);
    assert!(!ran_out(&form), "{:?}", form.warnings);
}

#[test]
fn a_nested_page_set_of_occur_max_zero_gives_no_page() {
    let ps = format!(r#"<pageSet><pageSet><occur max="0"/>{}</pageSet>{}</pageSet>"#, area("none", ""), area("P", ""));
    let form = layout_xml(&xdp(&ps, &sections(2), "")).unwrap();
    assert_eq!(areas_of(&form), ["P", "P"]);
}

#[test]
fn a_huge_page_set_occur_max_is_capped_with_a_warning() {
    let (tpl, warnings) = parse(&xdp(&format!(r#"<pageSet><occur max="5000"/>{}</pageSet>"#, area("P", "")), "", "")).unwrap();
    let runs = tpl.root.page_set.as_ref().and_then(|ps| ps.sequence.occur_max);
    assert_eq!(runs, Some(1000));
    assert!(warnings.iter().any(|w| w.contains("above 1000")), "{warnings:?}");
    let (tpl, warnings) = parse(&xdp(&format!(r#"<pageSet><occur max="1000"/>{}</pageSet>"#, area("P", "")), "", "")).unwrap();
    assert_eq!(tpl.root.page_set.as_ref().and_then(|ps| ps.sequence.occur_max), Some(1000));
    assert!(!warnings.iter().any(|w| w.contains("above 1000")), "{warnings:?}");
}

#[test]
fn page_sets_nested_too_deep_are_not_read() {
    let depth = 100;
    let ps = format!("<pageSet>{}{}{}</pageSet>", "<pageSet>".repeat(depth), area("deep", ""), "</pageSet>".repeat(depth));
    let ps = ps.replacen("<pageSet>", &format!("<pageSet>{}", area("top", r#"<occur max="1"/>"#)), 1);
    let form = layout_xml(&xdp(&ps, &sections(2), "")).unwrap();
    assert_eq!(areas_of(&form), ["top", "top"]);
}

/// Members `pepperoni`, `greenPeppers` and `olives` of the set `topping`, each with a field `n`.
fn toppings(relation: &str, first_occur: &str) -> String {
    let member = |name: &str, occur: &str| {
        format!(r#"<subform name="{name}" layout="tb">{occur}<field name="n" w="2in" h="0.3in"><ui><textEdit/></ui></field></subform>"#)
    };
    format!(
        r#"<subformSet name="topping" relation="{relation}">{}{}{}</subformSet>"#,
        member("pepperoni", first_occur),
        member("greenPeppers", ""),
        member("olives", "")
    )
}

fn data(members: &[(&str, &str)]) -> String {
    let inner: String = members.iter().map(|(m, v)| format!("<{m}><n>{v}</n></{m}>")).collect();
    format!("<form><topping>{inner}</topping></form>")
}

/// The member each laid-out field is in, top to bottom.
fn members(form: &Form) -> Vec<String> {
    let mut ws = widgets(form);
    ws.sort_by(|a, b| a.rect.y.total_cmp(&b.rect.y));
    ws.iter().filter_map(|w| ["pepperoni", "greenPeppers", "olives"].into_iter().find(|m| w.som.contains(m))).map(str::to_string).collect()
}

#[test]
fn a_choice_set_keeps_the_member_whose_data_comes_first() {
    let form = layout_xml(&xdp("", &toppings("choice", ""), &data(&[("olives", "o"), ("pepperoni", "p")]))).unwrap();
    assert_eq!(members(&form), ["olives"]);
    assert_eq!(widgets(&form).first().and_then(|w| w.value.as_deref()), Some("o"));
    // The member kept has no minimum: one data instance is one instance.
    let form = layout_xml(&xdp("", &toppings("choice", r#"<occur min="3" max="-1"/>"#), &data(&[("pepperoni", "p")]))).unwrap();
    assert_eq!(members(&form), ["pepperoni"]);
}

#[test]
fn a_choice_set_keeps_no_member_the_data_does_not_match() {
    let none = layout_xml(&xdp("", &toppings("choice", ""), "<form><topping><other/></topping></form>")).unwrap();
    assert!(members(&none).is_empty(), "{:?}", members(&none));
}

#[test]
fn a_choice_set_with_no_data_keeps_its_first_member() {
    let empty = layout_xml(&xdp("", &toppings("choice", ""), "")).unwrap();
    assert_eq!(members(&empty), ["pepperoni"]);
}

#[test]
fn with_no_data_a_choice_set_makes_its_first_member_as_often_as_its_initial_unless_one_is_picked() {
    let (tpl, _) = crate::parse(&xdp("", &toppings("choice", r#"<occur initial="3" max="-1"/>"#), "")).unwrap();
    let form = layout_with_options(&tpl, None, LayoutOptions::default()).unwrap();
    assert_eq!(members(&form), ["pepperoni", "pepperoni", "pepperoni"], "the member's own initial (pp. 350-351)");
    let one = LayoutOptions::default().with_choice_initial(ChoiceInitial::One);
    let form = layout_with_options(&tpl, None, one).unwrap();
    assert_eq!(members(&form), ["pepperoni"], "initial set aside (p. 340)");
    // With data, the member's initial doesn't count either way.
    let d = data(&[("pepperoni", "p")]);
    let form = layout_xml(&xdp("", &toppings("choice", r#"<occur initial="3" max="-1"/>"#), &d)).unwrap();
    assert_eq!(members(&form), ["pepperoni"]);
}

#[test]
fn an_empty_data_element_is_no_data_for_a_choice_set() {
    let xml = xdp("", &toppings("choice", r#"<occur initial="3" max="-1"/>"#), "EMPTY").replace("<xfa:data>EMPTY</xfa:data>", "<xfa:data/>");
    let (tpl, _) = crate::parse(&xml).unwrap();
    let data = crate::parse_datasets(&xml);
    assert!(data.is_some(), "an empty xfa:data parses as data");
    let form = layout_with_options(&tpl, data.as_ref(), LayoutOptions::default()).unwrap();
    assert_eq!(members(&form), ["pepperoni", "pepperoni", "pepperoni"], "the member's own initial (pp. 350-351)");
    let one = LayoutOptions::default().with_choice_initial(ChoiceInitial::One);
    let form = layout_with_options(&tpl, data.as_ref(), one).unwrap();
    assert_eq!(members(&form), ["pepperoni"], "initial set aside (p. 340)");
}

#[test]
fn a_choice_member_the_data_picks_is_made_as_often_as_the_data_has_it_unless_one_is_picked() {
    let d = data(&[("pepperoni", "a"), ("pepperoni", "b"), ("olives", "o")]);
    let xml = xdp("", &toppings("choice", r#"<occur max="-1"/>"#), &d);
    let (tpl, _) = crate::parse(&xml).unwrap();
    let data = crate::parse_datasets(&xml);
    let form = layout_with_options(&tpl, data.as_ref(), LayoutOptions::default()).unwrap();
    assert_eq!(members(&form), ["pepperoni", "pepperoni"], "as the data holds (p. 852)");
    let one = LayoutOptions::default().with_choice_instances(ChoiceInstances::One);
    let form = layout_with_options(&tpl, data.as_ref(), one).unwrap();
    assert_eq!(members(&form), ["pepperoni"], "one copied (p. 349)");
}

#[test]
fn an_unordered_set_lays_out_the_members_in_the_data_order() {
    let d = data(&[("olives", "o"), ("greenPeppers", "g")]);
    let form = layout_xml(&xdp("", &toppings("unordered", ""), &d)).unwrap();
    assert_eq!(members(&form), ["olives", "greenPeppers", "pepperoni"], "matched first, in the data's order");
    let ordered = layout_xml(&xdp("", &toppings("ordered", ""), &d)).unwrap();
    assert_eq!(members(&ordered), ["pepperoni", "greenPeppers", "olives"]);
}

#[test]
fn an_unordered_set_gives_each_member_its_own_data_and_som() {
    let d = data(&[("olives", "o"), ("greenPeppers", "g")]);
    let form = layout_xml(&xdp("", &toppings("unordered", ""), &d)).unwrap();
    let mut ws = widgets(&form);
    ws.sort_by(|a, b| a.rect.y.total_cmp(&b.rect.y));
    let got: Vec<(&str, Option<&str>)> = ws.iter().map(|w| (w.som.as_str(), w.value.as_deref())).collect();
    assert_eq!(
        got,
        [
            ("form[0].topping[0].olives[0].n[0]", Some("o")),
            ("form[0].topping[0].greenPeppers[0].n[0]", Some("g")),
            ("form[0].topping[0].pepperoni[0].n[0]", None)
        ]
    );
}

/// The page areas of four sections, each starting a page, laid out with `omitted`.
fn omitted_max_areas(ps: &str, omitted: PageOccurMax) -> Form {
    let (tpl, _) = crate::parse(&xdp(ps, &sections(4), "")).unwrap();
    layout_with_options(&tpl, None, LayoutOptions::default().with_page_occur_max(omitted)).unwrap()
}

#[test]
fn a_page_set_occur_without_a_max_runs_its_min_by_default_and_without_limit_as_an_option() {
    let ps = format!(r#"<pageSet><occur min="2"/>{}</pageSet>"#, area("P", r#"<occur max="1"/>"#));
    let form = omitted_max_areas(&ps, PageOccurMax::MinOrOne);
    assert_eq!(areas_of(&form), ["P", "P"]);
    assert!(ran_out(&form), "{:?}", form.warnings);
    let form = omitted_max_areas(&ps, PageOccurMax::Unbounded);
    assert_eq!(areas_of(&form), ["P", "P", "P", "P"]);
    assert!(!ran_out(&form), "{:?}", form.warnings);
}

#[test]
fn a_page_area_occur_without_a_max_is_used_its_min_by_default_and_without_limit_as_an_option() {
    let ps = format!("<pageSet>{}{}</pageSet>", area("A", r#"<occur min="1"/>"#), area("B", ""));
    assert_eq!(areas_of(&omitted_max_areas(&ps, PageOccurMax::MinOrOne)), ["A", "B", "B", "B"]);
    assert_eq!(areas_of(&omitted_max_areas(&ps, PageOccurMax::Unbounded)), ["A", "A", "A", "A"]);
}
