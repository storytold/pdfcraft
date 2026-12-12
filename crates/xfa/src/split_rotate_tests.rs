//! Breaks through a tall draw's text keep its `orphans` and `widows` (XFA 3.3, "para"), and a
//! turned draw in a flow takes the room it stands in once turned.

use crate::layout::{Item, Page};
use crate::{LayoutOptions, LineConflict, XfaError, layout_with_options, layout_xml, parse};

/// A flowed form whose content areas are 100pt tall, holding `body`.
fn flowed(body: &str) -> String {
    format!(
        r#"<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/"><template xmlns="http://www.xfa.org/schema/xfa-template/3.3/"><subform name="form" layout="tb"><pageSet><pageArea name="p"><contentArea x="36pt" y="36pt" w="300pt" h="100pt"/><medium short="400pt" long="200pt"/></pageArea></pageSet>{body}</subform></template></xdp:xdp>"#
    )
}

/// A spacer `h` tall, then a draw 40pt wide of `lines` words, one to a line at a 12pt pitch,
/// taller than a content area, with `para`'s attributes.
fn tall_text(spacer: f64, lines: usize, para: &str) -> String {
    let words: Vec<String> = (1..=lines).map(|i| format!("Line{i:02}")).collect();
    flowed(&format!(
        r#"<draw name="gap" w="300pt" h="{spacer}pt"/><draw name="t" w="40pt" h="{h}pt"><value><text>{text}</text></value><font typeface="Helvetica" size="10pt"/><para lineHeight="12pt" {para}/></draw>"#,
        h = 12 * lines,
        text = words.join(" ")
    ))
}

/// The words of the tall text on each page, laid out with the default options.
fn lines_per_page(xdp: &str) -> Vec<Vec<String>> {
    let form = layout_xml(xdp).expect("lays out");
    form.pages.iter().map(|p| words(p).into_iter().filter(|w| w.starts_with("Line")).collect()).collect()
}

/// [`lines_per_page`], laid out with `conflict`.
fn lines_per_page_with(xdp: &str, conflict: LineConflict) -> Vec<Vec<String>> {
    let (tpl, _) = parse(xdp).expect("parses");
    let form = layout_with_options(&tpl, None, LayoutOptions::default().with_line_conflict(conflict)).expect("lays out");
    form.pages.iter().map(|p| words(p).into_iter().filter(|w| w.starts_with("Line")).collect()).collect()
}

fn words(page: &Page) -> Vec<String> {
    page.items.iter().filter_map(text_of).collect()
}

fn text_of(item: &Item) -> Option<String> {
    match item {
        Item::Text(s) => Some(s.text.trim().to_owned()),
        Item::Only { item, .. } => text_of(item),
        _ => None,
    }
}

/// The breaks of `pages` (lines of one draw, page by page) keep each of its `total` lines once
/// and in order, at least `orphans` on the first page that holds some and `widows` on the last.
fn assert_kept(pages: &[Vec<String>], total: usize, orphans: usize, widows: usize) {
    let expected: Vec<String> = (1..=total).map(|i| format!("Line{i:02}")).collect();
    assert_eq!(pages.concat(), expected, "every line once, in order: {pages:?}");
    let held: Vec<usize> = pages.iter().map(Vec::len).filter(|n| *n > 0).collect();
    if held.len() > 1 {
        assert!(held.first().is_some_and(|n| *n >= orphans), "orphans: {pages:?}");
        assert!(held.last().is_some_and(|n| *n >= widows), "widows: {pages:?}");
    }
}

/// With two lines of room left under a 70pt spacer, a draw that keeps three orphans starts on
/// the next page instead; one that keeps two leaves them where they are.
#[test]
fn a_break_that_would_leave_too_few_lines_above_moves_the_draw_on() {
    let free = lines_per_page(&tall_text(70.0, 12, ""));
    let room = free.first().map_or(0, Vec::len);
    assert!(room > 0 && room < 3, "the spacer leaves fewer than three lines of room: {free:?}");
    let two = lines_per_page(&tall_text(70.0, 12, r#"orphans="2""#));
    assert_eq!(two.first().map(Vec::len), Some(room), "{two:?}");
    assert_kept(&two, 12, 2, 1);
    let three = lines_per_page(&tall_text(70.0, 12, r#"orphans="3""#));
    assert_eq!(three.first().map(Vec::len), Some(0), "it moves on whole: {three:?}");
    assert_kept(&three, 12, 3, 1);
}

/// Nine lines in 100pt areas leave one line for the next page; `widows="3"` carries at least
/// three there.
#[test]
fn a_break_that_would_leave_too_few_lines_below_carries_more_of_them() {
    let free = lines_per_page(&tall_text(0.0, 9, ""));
    assert!(free.last().is_some_and(|p| p.len() < 3), "{free:?}");
    assert_kept(&free, 9, 1, 1);
    let kept = lines_per_page(&tall_text(0.0, 9, r#"widows="3""#));
    assert_eq!(kept.len(), free.len(), "{kept:?}");
    assert_kept(&kept, 9, 1, 3);
}

/// When both can't be kept on this page (one line of room for two orphans), the text moves on
/// whole.
#[test]
fn orphans_and_widows_together_never_lose_a_line() {
    let both = lines_per_page(&tall_text(80.0, 10, r#"orphans="2" widows="2""#));
    assert_eq!(both.first().map(Vec::len), Some(0), "{both:?}");
    assert_kept(&both, 10, 2, 2);
}

/// Text shown on screen only (`relevant="-print"`) keeps its orphans as text shown everywhere does.
#[test]
fn text_shown_in_one_view_only_keeps_its_orphans() {
    let xdp = tall_text(70.0, 12, r#"orphans="3""#).replace(r#"<draw name="t" "#, r#"<draw name="t" relevant="-print" "#);
    let three = lines_per_page(&xdp);
    assert_eq!(three.first().map(Vec::len), Some(0), "it moves on whole: {three:?}");
    assert_kept(&three, 12, 3, 1);
}

/// Ten lines with six orphans and five widows, under a spacer that leaves room for six: too few
/// lines for both. By default the draw moves on whole; the options keep the widows (five lines
/// above, five below) or the orphans (the break where it falls).
#[test]
fn with_too_few_lines_for_orphans_and_widows_the_option_says_which_yields() {
    let xdp = tall_text(20.0, 10, r#"orphans="6" widows="5""#);
    let free = lines_per_page(&tall_text(20.0, 10, ""));
    let room = free.first().map_or(0, Vec::len);
    assert!((6..8).contains(&room), "the spacer leaves room for six or seven lines: {free:?}");
    let whole = lines_per_page_with(&xdp, LineConflict::MoveWhole);
    assert_eq!(whole, lines_per_page(&xdp), "moving on whole is the default");
    assert_eq!(whole.first().map(Vec::len), Some(0), "it moves on whole: {whole:?}");
    assert_kept(&whole, 10, 1, 1);
    let widows = lines_per_page_with(&xdp, LineConflict::KeepWidows);
    assert_eq!(widows.iter().map(Vec::len).collect::<Vec<_>>(), [5, 5], "{widows:?}");
    let orphans = lines_per_page_with(&xdp, LineConflict::KeepOrphans);
    assert_eq!(orphans.iter().map(Vec::len).collect::<Vec<_>>(), [room, 10 - room], "{orphans:?}");
}

/// Twelve lines with three orphans and ten widows, two lines of room: the orphans don't fit, so
/// `KeepWidows` moves the draw on whole as the default does, not keeping two lines above.
#[test]
fn keeping_widows_never_keeps_fewer_orphans_than_fit() {
    let xdp = tall_text(70.0, 12, r#"orphans="3" widows="10""#);
    let free = lines_per_page(&tall_text(70.0, 12, ""));
    assert_eq!(free.first().map(Vec::len), Some(2), "two lines of room: {free:?}");
    let widows = lines_per_page_with(&xdp, LineConflict::KeepWidows);
    assert_eq!(widows.first().map(Vec::len), Some(0), "it moves on whole: {widows:?}");
    assert_kept(&widows, 12, 1, 1);
}

/// A positioned subform of `draws` tall draws, each of 10 lines keeping two orphans, one under
/// the other.
fn many_tall(draws: usize) -> String {
    let words: Vec<String> = (1..=10).map(|i| format!("Line{i:02}")).collect();
    let body: String = (0..draws)
        .map(|i| {
            format!(
                r#"<draw name="t{i}" y="{y}pt" w="40pt" h="120pt"><value><text>{text}</text></value><font typeface="Helvetica" size="10pt"/><para lineHeight="12pt" orphans="2"/></draw>"#,
                y = i * 130,
                text = words.join(" ")
            )
        })
        .collect();
    flowed(&format!(r#"<subform name="s" w="300pt">{body}</subform>"#))
}

/// Many tall draws in one split each cost the line rule a read of every item still to place:
/// that work is charged to the layout's budget, so a form with too many of them stops.
#[test]
fn many_tall_draws_in_one_split_spend_the_layout_budget() {
    let few = lines_per_page(&many_tall(8));
    assert_eq!(few.iter().map(Vec::len).sum::<usize>(), 80, "{few:?}");
    let (tpl, _) = parse(&many_tall(80)).expect("parses");
    let many = layout_with_options(&tpl, None, LayoutOptions::default());
    assert!(matches!(many, Err(XfaError::TooLarge(_))), "{:?}", many.map(|f| f.pages.len()));
}

/// A draw lower down a subform that splits moves on from its own top, not the subform's, when
/// its orphans don't fit: what stands above it in the subform stays.
#[test]
fn a_draw_inside_a_splitting_subform_moves_on_from_its_own_top() {
    let wrapped = |para: &str| {
        let xdp = tall_text(70.0, 12, para).replace(r#"<draw name="t" "#, r#"<draw name="t" y="70pt" "#);
        let open = xdp.find(r#"<draw name="gap""#).unwrap_or(0);
        let close = xdp.find("</subform></template>").unwrap_or(xdp.len());
        format!(r#"{}<subform name="s" w="300pt">{}</subform>{}"#, &xdp[..open], &xdp[open..close], &xdp[close..])
    };
    let free = lines_per_page(&wrapped(""));
    let room = free.first().map_or(0, Vec::len);
    assert!(room > 0 && room < 3, "{free:?}");
    let three = lines_per_page(&wrapped(r#"orphans="3""#));
    assert_eq!(three.first().map(Vec::len), Some(0), "it moves on whole: {three:?}");
    assert_kept(&three, 12, 3, 1);
}

/// More orphans than a content area holds lines: a draw that starts the area can't move to a
/// better one, so each break falls where it would and every area is filled.
#[test]
fn more_orphans_than_an_area_holds_break_where_they_fall() {
    let free = lines_per_page(&tall_text(0.0, 20, ""));
    let kept = lines_per_page(&tall_text(0.0, 20, r#"orphans="9""#));
    assert_eq!(kept, free, "{kept:?}");
    assert_kept(&kept, 20, 1, 1);
    assert!(kept.len() >= 3 && kept.first().is_some_and(|p| p.len() > 1), "{kept:?}");
}

/// `orphans` and `widows` read whole numbers only, a huge one as the most they keep.
#[test]
fn orphan_and_widow_counts_read_whole_numbers_only() {
    let count = |value: &str| {
        let xdp = tall_text(0.0, 2, &format!(r#"orphans="{value}" widows="{value}""#));
        let (template, _) = crate::parse(&xdp).expect("parses");
        let draw = template.root.children.iter().find_map(|n| match n {
            crate::model::Node::Draw(d) if d.common.name.as_deref() == Some("t") => Some((d.common.para.orphans, d.common.para.widows)),
            _ => None,
        });
        draw.expect("the draw")
    };
    assert_eq!(count("3"), (Some(3), Some(3)));
    assert_eq!(count(" 7 "), (Some(7), Some(7)));
    assert_eq!(count("5000"), (Some(1000), Some(1000)));
    assert_eq!(count("99999999999"), (Some(1000), Some(1000)));
    for unread in ["-3", "+3", "2.5", "two", "", "3x"] {
        assert_eq!(count(unread), (None, None), "{unread:?}");
    }
    // A huge count still lays out, keeping every line.
    let huge = lines_per_page(&tall_text(0.0, 20, r#"orphans="99999999999" widows="99999999999""#));
    assert_kept(&huge, 20, 1, 1);
}

/// A draw turned a quarter in a top-to-bottom flow takes its width down the page and its height
/// across, and what follows starts below that.
#[test]
fn a_turned_draw_in_a_flow_takes_the_room_it_stands_in() {
    for rotate in ["90", "270"] {
        let xdp = flowed(&format!(
            r#"<draw name="a" w="40pt" h="10pt" rotate="{rotate}"><value><text>Up</text></value></draw><draw name="b" w="60pt" h="20pt"><value><text>After</text></value></draw>"#
        ));
        let form = layout_xml(&xdp).expect("lays out");
        let page = form.pages.first().expect("a page");
        let turned: Vec<_> = page.items.iter().filter_map(|i| if let Item::Turned(t) = i { Some(t) } else { None }).collect();
        assert_eq!(turned.len(), 1, "{rotate}: {:?}", page.items);
        let t = turned[0];
        assert!((t.extent.0 - 36.0).abs() < 0.01 && (t.extent.1 - 76.0).abs() < 0.01, "{rotate}: {:?}", t.extent);
        let after = page.items.iter().find_map(|i| if let Item::Text(s) = i { s.text.contains("After").then_some(s.baseline) } else { None });
        assert!(after.is_some_and(|b| b > 76.0), "{rotate}: the next draw starts below the turned one: {after:?}");
        // The turned text stands in the 10pt-wide column at the left of the flow.
        let (ax, _) = t.about;
        let left = if rotate == "90" { ax } else { ax - 10.0 };
        assert!((left - 36.0).abs() < 0.01, "{rotate}: {:?}", t.about);
    }
}

/// A turned draw in a flow that doesn't fit what is left of a page moves on whole, by the room it
/// stands in once turned.
#[test]
fn a_turned_draw_in_a_flow_moves_on_whole_by_its_turned_height() {
    let xdp = flowed(r#"<draw name="gap" w="300pt" h="80pt"/><draw name="a" w="40pt" h="10pt" rotate="90"><value><text>Up</text></value></draw>"#);
    let form = layout_xml(&xdp).expect("lays out");
    let turned = |p: &Page| p.items.iter().filter_map(|i| if let Item::Turned(t) = i { Some(t.extent) } else { None }).collect::<Vec<_>>();
    let pages: Vec<_> = form.pages.iter().map(turned).collect();
    assert_eq!(pages.len(), 2, "{pages:?}");
    assert!(pages[0].is_empty(), "{pages:?}");
    assert!(pages[1].len() == 1 && (pages[1][0].0 - 36.0).abs() < 0.01 && (pages[1][0].1 - 76.0).abs() < 0.01, "{pages:?}");
}

/// Turned a half turn, a draw keeps its own size in a flow and turns in place.
#[test]
fn a_half_turned_draw_in_a_flow_turns_in_place() {
    let xdp = flowed(r#"<draw name="a" w="40pt" h="10pt" rotate="180"><value><text>Down</text></value></draw>"#);
    let form = layout_xml(&xdp).expect("lays out");
    let page = form.pages.first().expect("a page");
    let t = page.items.iter().find_map(|i| if let Item::Turned(t) = i { Some(t) } else { None }).expect("turned");
    assert_eq!(t.quarters, 2);
    assert!((t.extent.0 - 36.0).abs() < 0.01 && (t.extent.1 - 46.0).abs() < 0.01, "{:?}", t.extent);
    assert!((t.about.0 - 76.0).abs() < 0.01 && (t.about.1 - 46.0).abs() < 0.01, "{:?}", t.about);
}
