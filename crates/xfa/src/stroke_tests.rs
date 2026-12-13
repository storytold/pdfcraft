//! Edge strokes and caps: dashes, dots and their mixes, the four shaded strokes, and the cap
//! of a line (XFA 3.3, "The edge element", `stroke` and `cap`, pp. 687–689).

use std::sync::Arc;

use pdfcraft_cos::{Document, Object};

use super::*;
use crate::fixtures::shell;
use crate::layout::{Dash, Item};
use crate::model::{Cap, Rect};
use crate::pdf::stroke_style;

/// A one-page form holding `draws`.
fn form(draws: &str) -> String {
    format!(
        r#"<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/">
<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/"><subform name="form">
 <pageSet><pageArea name="p"><contentArea x="36pt" y="36pt" w="540pt" h="720pt"/><medium short="612pt" long="792pt"/></pageArea></pageSet>
 <subform name="body" w="540pt" h="720pt">{draws}</subform>
</subform></template>
</xdp:xdp>"#
    )
}

/// A level `line` draw, 100pt long, whose edge has the attributes `edge`.
fn line(edge: &str) -> String {
    format!(r#"<draw name="l" x="0pt" y="0pt" w="100pt" h="0pt"><value><line><edge {edge}/></line></value></draw>"#)
}

/// A 100pt square `rectangle` draw holding `edges`.
fn square_of(edges: &str) -> String {
    format!(r#"<draw name="r" x="0pt" y="0pt" w="100pt" h="100pt"><value><rectangle>{edges}</rectangle></value></draw>"#)
}

/// A 100pt square whose four edges have the attributes `edge`.
fn square(edge: &str) -> String {
    square_of(&format!("<edge {edge}/>"))
}

/// A line laid out on a page: from, to, width, colour, dash and cap.
type Drawn = ((f64, f64), (f64, f64), f64, [f64; 3], Dash, Cap);

/// The lines laid out on the first page of `xdp`.
fn lines(xdp: &str) -> Vec<Drawn> {
    let form = layout_xml(xdp).unwrap();
    form.pages[0]
        .items
        .iter()
        .filter_map(|i| match i {
            Item::Line { from, to, width, color, dash, cap } => Some((*from, *to, *width, *color, *dash, *cap)),
            _ => None,
        })
        .collect()
}

/// The decoded content of the first page once `xdp` is rendered into a PDF.
fn page_ops(xdp: &str) -> String {
    let mut doc = Document::open(Arc::new(shell(xdp))).unwrap();
    render_into(&mut doc).unwrap();
    let root = doc.get(doc.root().unwrap());
    let pages = doc.resolve(root.as_dict().unwrap().get(b"Pages").unwrap());
    let kid = pages.as_dict().unwrap().get(b"Kids").unwrap().as_array().unwrap()[0].clone();
    let page = doc.resolve(&kid);
    let contents = doc.resolve(page.as_dict().unwrap().get(b"Contents").unwrap());
    let Object::Stream(c) = &*contents else { panic!("a content stream") };
    String::from_utf8_lossy(&c.decoded().unwrap()).into_owned()
}

/// The dash array `stroke_style` writes, as numbers.
fn dash_array(ops: &str) -> Vec<f64> {
    let Some((_, rest)) = ops.split_once('[') else { return Vec::new() };
    let Some((inner, _)) = rest.split_once(']') else { return Vec::new() };
    inner.split_whitespace().map(|v| v.parse().unwrap()).collect()
}

/// Each dashed stroke reads its own pattern, a line's default cap is square, and the written
/// pattern scales with the line's width: a dash is longer than a dot, a dash-dot repeats in
/// four parts and a dash-dot-dot in six.
#[test]
fn each_dashed_stroke_has_its_own_pattern() {
    for (stroke, dash, parts) in [
        ("dashed", Dash::Dashed, 2),
        ("dotted", Dash::Dotted, 2),
        ("dashDot", Dash::DashDot, 4),
        ("dashDotDot", Dash::DashDotDot, 6),
        ("solid", Dash::Solid, 0),
    ] {
        let drawn = lines(&form(&line(&format!(r#"stroke="{stroke}" thickness="3pt""#))));
        assert_eq!(drawn.len(), 1, "{stroke}: {drawn:?}");
        assert_eq!((drawn[0].4, drawn[0].5), (dash, Cap::Square), "{stroke}");
        let (thin, thick) = (dash_array(&stroke_style(dash, Cap::Butt, 1.0)), dash_array(&stroke_style(dash, Cap::Butt, 3.0)));
        assert_eq!(thin.len(), parts, "{stroke}");
        assert!(thin.iter().zip(&thick).all(|(a, b)| (b - 3.0 * a).abs() < 1e-9), "{stroke}: {thin:?} {thick:?}");
    }
    let (dash, dot) = (dash_array(&stroke_style(Dash::DashDot, Cap::Butt, 1.0)), dash_array(&stroke_style(Dash::Dotted, Cap::Butt, 1.0)));
    assert!(dash[0] > dash[2] && dash[0] > dot[0], "{dash:?} {dot:?}");
    assert!(stroke_style(Dash::Dashed, Cap::Square, 3.0).starts_with("2 J ["));
    assert_eq!(stroke_style(Dash::Solid, Cap::Square, 3.0), "2 J ");
}

/// A round or square cap reaches half the width past each end of a dash, so each dash is
/// shortened and each gap widened by the width: the period and what shows are those of the
/// butt pattern. A solid butt line sets nothing.
#[test]
fn a_cap_keeps_what_the_pattern_shows() {
    for dash in [Dash::Dashed, Dash::Dotted, Dash::DashDot, Dash::DashDotDot] {
        let butt = dash_array(&stroke_style(dash, Cap::Butt, 2.0));
        for (cap, op) in [(Cap::Round, "1 J ["), (Cap::Square, "2 J [")] {
            let ops = stroke_style(dash, cap, 2.0);
            assert!(ops.starts_with(op), "{ops}");
            let capped = dash_array(&ops);
            assert_eq!(capped.len(), butt.len(), "{dash:?} {cap:?}");
            for (i, (c, b)) in capped.iter().zip(&butt).enumerate() {
                let shown = if i % 2 == 0 { c + 2.0 } else { c - 2.0 };
                assert!((shown - b).abs() < 1e-9, "{dash:?} {cap:?}: {capped:?} {butt:?}");
            }
        }
    }
    assert_eq!(stroke_style(Dash::Solid, Cap::Butt, 2.0), "");
}

/// A line's ends are finished as its edge's `cap` says, squared off by default.
#[test]
fn a_line_is_capped_as_its_edge_says() {
    for (attr, cap) in [("", Cap::Square), (r#"cap="square""#, Cap::Square), (r#"cap="butt""#, Cap::Butt), (r#"cap="round""#, Cap::Round)] {
        let drawn = lines(&form(&line(attr)));
        assert_eq!(drawn.iter().map(|l| l.5).collect::<Vec<_>>(), [cap], "{attr}");
    }
}

/// The written page strokes each line with its own width, cap and dash.
#[test]
fn the_written_line_carries_its_cap_and_dash() {
    let ops = page_ops(&form(&format!(
        "{}{}",
        line(r#"stroke="dotted" cap="round" thickness="2pt""#),
        line(r#"stroke="dashDot" cap="butt" thickness="1pt""#)
    )));
    assert!(ops.contains(&format!(" 2 w {}", stroke_style(Dash::Dotted, Cap::Round, 2.0))), "{ops}");
    assert!(ops.contains(&format!(" 1 w {}", stroke_style(Dash::DashDot, Cap::Butt, 1.0))), "{ops}");
}

/// A filled polygon laid out on a page: its points and colour.
type Polygon = (Vec<(f64, f64)>, [f64; 3]);

/// A bevel laid out on a page: its fills (the black ring) and its polygons, each with its colour.
struct Bevel {
    fills: Vec<(Rect, [f64; 3])>,
    polygons: Vec<Polygon>,
    lines: usize,
}

/// The bevel of the first page of `xdp`.
fn bevel_of(xdp: &str) -> Bevel {
    let form = layout_xml(xdp).unwrap();
    let mut b = Bevel { fills: Vec::new(), polygons: Vec::new(), lines: 0 };
    for item in &form.pages[0].items {
        match item {
            Item::Fill { rect, color } => b.fills.push((*rect, *color)),
            Item::Polygon { points, color } => b.polygons.push((points.clone(), *color)),
            Item::Line { .. } => b.lines += 1,
            _ => {}
        }
    }
    b
}

/// The bevel of a 2pt square (at (36, 36), 100pt on a side) whose edges are all `stroke`.
fn shaded(stroke: &str) -> Bevel {
    bevel_of(&form(&square(&format!(r#"stroke="{stroke}" thickness="2pt""#))))
}

fn luma(c: [f64; 3]) -> f64 {
    c.iter().sum()
}

/// Every point of `points` lies within `inset` of the 100pt box at (36, 36).
fn within(points: &[(f64, f64)], inset: f64) -> bool {
    points.iter().all(|p| p.0 >= 36.0 + inset - 1e-9 && p.0 <= 136.0 - inset + 1e-9 && p.1 >= 36.0 + inset - 1e-9 && p.1 <= 136.0 - inset + 1e-9)
}

/// A lowered or raised square is a black ring half the edge wide just inside the box, and a
/// half-width bevel inside that: the upper-left half darker than the lower-right for lowered,
/// lighter for raised.
#[test]
fn a_lowered_or_raised_square_is_a_black_ring_and_an_inner_bevel() {
    for (stroke, upper_darker) in [("lowered", true), ("raised", false)] {
        let b = shaded(stroke);
        assert_eq!(b.lines, 0, "{stroke}");
        assert!(b.fills.iter().all(|(_, c)| luma(*c) < 1e-9), "{stroke}: the ring is black");
        let area: f64 = b.fills.iter().map(|(r, _)| r.w * r.h).sum();
        assert!((area - (100.0 * 100.0 - 98.0 * 98.0)).abs() < 1e-6, "{stroke}: a 1pt ring, no overlap: {area}");
        assert!(b.fills.iter().all(|(r, _)| within(&[(r.x, r.y), (r.right(), r.bottom())], 0.0)), "{stroke}");
        let [(upper, tl), (lower, br)] = b.polygons.as_slice() else { panic!("{stroke}: two halves") };
        assert!(within(upper, 1.0) && within(lower, 1.0), "{stroke}: inside the ring");
        assert!(upper.contains(&(37.0, 37.0)) && lower.contains(&(135.0, 135.0)), "{stroke}: {upper:?} {lower:?}");
        assert_eq!(luma(*tl) < luma(*br), upper_darker, "{stroke}: {tl:?} {br:?}");
    }
}

/// An etched or embossed square is two bevels, a full-width one at the box and a half-width one
/// inside it, shaded against each other: etched is a groove (the outer bevel darker at the upper
/// left, the inner lighter), embossed a ridge (the other way round).
#[test]
fn an_etched_or_embossed_square_is_two_bevels() {
    for (stroke, groove) in [("etched", true), ("embossed", false)] {
        let b = shaded(stroke);
        assert_eq!((b.lines, b.fills.len()), (0, 0), "{stroke}");
        let [(o_up, o_tl), (o_low, o_br), (i_up, i_tl), (i_low, i_br)] = b.polygons.as_slice() else { panic!("{stroke}: four halves") };
        assert!(o_up.contains(&(36.0, 36.0)) && o_low.contains(&(136.0, 136.0)) && o_up.contains(&(38.0, 38.0)), "{stroke}: 2pt at the box");
        assert!(within(i_up, 1.0) && within(i_low, 1.0) && i_up.contains(&(37.0, 37.0)), "{stroke}: inside, from half the width in");
        let (outer_upper_darker, inner_upper_darker) = (luma(*o_tl) < luma(*o_br), luma(*i_tl) < luma(*i_br));
        assert_eq!(outer_upper_darker, groove, "{stroke}: {o_tl:?} {o_br:?}");
        assert_eq!(inner_upper_darker, !groove, "{stroke}: {i_tl:?} {i_br:?}");
    }
}

/// The box takes its bevel from its first edge: a shaded first edge bevels the whole box, other
/// edges whatever they are, and hidden draws nothing; a shaded edge after a plain first one is
/// drawn as a solid line.
#[test]
fn a_box_is_bevelled_by_its_first_edge() {
    let b = bevel_of(&form(&square_of(r#"<edge stroke="lowered" thickness="2pt"/><edge stroke="dashed"/>"#)));
    assert_eq!((b.lines, b.polygons.len()), (0, 2));
    let b = bevel_of(&form(&square_of(r#"<edge stroke="lowered" thickness="2pt" presence="hidden"/><edge/>"#)));
    assert_eq!((b.lines, b.polygons.len(), b.fills.len()), (0, 0, 0));
    let drawn = lines(&form(&square_of(r#"<edge/><edge stroke="raised" thickness="2pt"/>"#)));
    assert_eq!(drawn.len(), 4);
    assert!(drawn.iter().all(|l| l.4 == Dash::Solid && luma(l.3) < 1e-9), "{drawn:?}");
}

/// A bevel's halves are written as filled paths through their points.
#[test]
fn a_bevel_is_written_as_filled_polygons() {
    let xdp = form(&square(r#"stroke="lowered" thickness="2pt""#));
    let ops = page_ops(&xdp);
    let b = bevel_of(&xdp);
    for (points, color) in &b.polygons {
        let written = crate::pdf::polygon(points, *color, 792.0);
        assert!(written.ends_with(" h f\n") && ops.contains(&written), "{written}\n{ops}");
    }
}

/// The greys of each clipped stroke of a rounded 2pt box whose edges are all `stroke`, in the
/// order written: the outer step's upper and lower halves, then the inner bevel's.
fn rounded_greys(stroke: &str) -> Vec<f64> {
    let ops = page_ops(&form(&square_of(&format!(r#"<edge stroke="{stroke}" thickness="2pt"/><corner radius="10pt"/>"#))));
    let clipped: Vec<&str> = ops.lines().filter(|l| l.contains(" W n ")).collect();
    assert!(clipped.iter().all(|l| l.ends_with(" S Q") && l.contains(" 1 w ")), "{stroke}: half-width strokes: {ops}");
    clipped.iter().map(|l| l.split(" RG ").next().unwrap_or_default().rsplit(' ').take(3).filter_map(|v| v.parse::<f64>().ok()).sum()).collect()
}

/// A rounded box with a shaded edge is shaded as a square one: its curves stroked in the outer
/// step's greys over the outer half of the edge and in the inner bevel's over the inner half,
/// each clipped to its side of the diagonal. Lowered and raised have a black outer step and an
/// inner bevel darker or lighter at the upper left; etched is a groove and embossed a ridge, so
/// raised and etched differ, as they do on a square box.
#[test]
fn a_rounded_shaded_box_is_shaded_as_a_square_one() {
    for (stroke, outer_upper_darker, inner_upper_darker) in
        [("lowered", None, true), ("raised", None, false), ("etched", Some(true), false), ("embossed", Some(false), true)]
    {
        let g = rounded_greys(stroke);
        let [o_up, o_low, i_up, i_low] = g.as_slice() else { panic!("{stroke}: four clipped strokes: {g:?}") };
        match outer_upper_darker {
            None => assert!(*o_up < 1e-9 && *o_low < 1e-9, "{stroke}: a black outer step: {g:?}"),
            Some(darker) => assert_eq!(o_up < o_low, darker, "{stroke}: {g:?}"),
        }
        assert_eq!(i_up < i_low, inner_upper_darker, "{stroke}: {g:?}");
    }
    assert_ne!(rounded_greys("raised"), rounded_greys("etched"));
}

/// A rounded box whose edges differ only in their caps is drawn rounded: a cap is a line's.
#[test]
fn a_rounded_box_whose_edges_differ_only_in_cap_stays_rounded() {
    let xdp = form(&square_of(r#"<edge cap="round"/><edge cap="butt"/><edge/><edge/><corner radius="10pt"/>"#));
    let laid = layout_xml(&xdp).unwrap();
    assert!(laid.pages[0].items.iter().any(|i| matches!(i, Item::Rounded(_))), "{:?}", laid.pages[0].items);
}

/// A dashed or dotted square keeps its pattern on each side, the sides ending square at the
/// box.
#[test]
fn a_dashed_square_keeps_its_pattern_on_each_side() {
    for (stroke, dash) in [("dotted", Dash::Dotted), ("dashDot", Dash::DashDot), ("dashDotDot", Dash::DashDotDot)] {
        let drawn = lines(&form(&square(&format!(r#"stroke="{stroke}""#))));
        assert_eq!(drawn.len(), 4, "{stroke}");
        assert!(drawn.iter().all(|l| l.4 == dash && l.5 == Cap::Butt), "{stroke}: {drawn:?}");
    }
}

/// The pages a 1440pt box with `edge` takes on 720pt content areas.
fn pages_of_tall_box(edge: &str) -> usize {
    let draw = format!(r#"<draw name="r" x="0pt" y="0pt" w="100pt" h="1440pt"><value><rectangle><edge {edge}/></rectangle></value></draw>"#);
    let xdp = form(&draw).replace(r#" w="540pt" h="720pt">"#, r#" w="540pt">"#);
    layout_xml(&xdp).unwrap().pages.len()
}

/// A shaded box ending exactly on a page cut takes the pages a plain one does: the points on
/// the cut belong to the page above, not to a zero-area piece on the next.
#[test]
fn a_shaded_box_ending_on_a_page_cut_adds_no_page() {
    let plain = pages_of_tall_box(r#"stroke="solid" thickness="2pt""#);
    assert_eq!(plain, 2, "a 1440pt box fills two 720pt pages");
    for stroke in ["etched", "embossed", "raised", "lowered"] {
        assert_eq!(pages_of_tall_box(&format!(r#"stroke="{stroke}" thickness="2pt""#)), plain, "{stroke}");
    }
}
