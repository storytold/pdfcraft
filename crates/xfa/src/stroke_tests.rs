//! Edge strokes and caps: dashes, dots and their mixes, the four shaded strokes, and the cap
//! of a line (XFA 3.3, "The edge element", `stroke` and `cap`, pp. 687–689).

use std::sync::Arc;

use pdfcraft_cos::{Document, Object};

use super::*;
use crate::fixtures::shell;
use crate::layout::{Dash, Item};
use crate::model::Cap;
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

/// The sides of square `xdp` in the order top, right, bottom, left: each side's lines as
/// (offset into the box, width, colour).
fn sides(xdp: &str) -> Vec<Vec<(f64, f64, [f64; 3])>> {
    let drawn = lines(xdp);
    // The box is at (36, 36) and 100pt on a side.
    let into = |l: &Drawn| -> [Option<f64>; 4] {
        let ((x0, y0), (_, y1)) = (l.0, l.1);
        let level = (y0 - y1).abs() < 1e-9;
        [
            (level && y0 < 86.0).then_some(y0 - 36.0),
            (!level && x0 > 86.0).then_some(136.0 - x0),
            (level && y0 > 86.0).then_some(136.0 - y0),
            (!level && x0 < 86.0).then_some(x0 - 36.0),
        ]
    };
    (0..4).map(|side| drawn.iter().filter_map(|l| into(l)[side].map(|d| (d, l.2, l.3))).collect()).collect()
}

/// The tone of a shade of a black edge: dark when black, light when lighter.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Tone {
    Dark,
    Light,
}

use Tone::{Dark as DARK, Light as LIGHT};

fn tone(c: [f64; 3]) -> Tone {
    if c.iter().all(|v| *v < 1e-9) { DARK } else { LIGHT }
}

/// The sides of a 2pt black square with shaded edge `stroke`, each line's colour as its tone.
fn shaded_sides(stroke: &str) -> Vec<Vec<(f64, f64, Tone)>> {
    sides(&form(&square(&format!(r#"stroke="{stroke}" thickness="2pt""#))))
        .into_iter()
        .map(|side| side.into_iter().map(|(d, w, c)| (d, w, tone(c))).collect())
        .collect()
}

/// A lowered square is dark at the top and left and light at the bottom and right; a raised one
/// is the reverse. Each side is one line its edge's width, inside the box.
#[test]
fn a_lowered_or_raised_square_is_shaded_by_side() {
    let one = |c: Tone| vec![(1.0, 2.0, c)];
    assert_eq!(shaded_sides("lowered"), [one(DARK), one(LIGHT), one(LIGHT), one(DARK)]);
    assert_eq!(shaded_sides("raised"), [one(LIGHT), one(DARK), one(DARK), one(LIGHT)]);
}

/// An etched square's sides are two half-width bands: the outer one shaded as lowered, the inner
/// one as raised. An embossed square is the reverse.
#[test]
fn an_etched_or_embossed_square_has_two_bands_a_side() {
    let two = |outer: Tone, inner: Tone| vec![(0.5, 1.0, outer), (1.5, 1.0, inner)];
    assert_eq!(shaded_sides("etched"), [two(DARK, LIGHT), two(LIGHT, DARK), two(LIGHT, DARK), two(DARK, LIGHT)]);
    assert_eq!(shaded_sides("embossed"), [two(LIGHT, DARK), two(DARK, LIGHT), two(DARK, LIGHT), two(LIGHT, DARK)]);
}

/// The two tones come from the edge's own colour: one darker and one lighter, each keeping the
/// order of its channels.
#[test]
fn a_shaded_edge_takes_its_tones_from_its_colour() {
    let xdp = form(&square_of(r#"<edge stroke="lowered" thickness="2pt"><color value="200,0,100"/></edge>"#));
    let got = sides(&xdp);
    let c = [200.0 / 255.0, 0.0, 100.0 / 255.0];
    let (top, bottom) = (got[0][0].2, got[2][0].2);
    assert!(top[0] < c[0] && top[2] < c[2] && top[0] > top[2] && top[2] >= top[1], "{top:?}");
    assert!(bottom.iter().zip(c).all(|(b, v)| *b > v && *b < 1.0) && bottom[0] > bottom[2] && bottom[2] > bottom[1], "{bottom:?}");
}

/// A shaded line is two half-width bands, one above the other: lowered and etched are dark
/// above, raised and embossed light above. The bands keep the edge's cap.
#[test]
fn a_shaded_line_is_two_bands() {
    for (stroke, above, below) in [("lowered", DARK, LIGHT), ("etched", DARK, LIGHT), ("raised", LIGHT, DARK), ("embossed", LIGHT, DARK)] {
        let drawn = lines(&form(&line(&format!(r#"stroke="{stroke}" thickness="2pt" cap="butt""#))));
        assert_eq!(drawn.len(), 2, "{stroke}: {drawn:?}");
        let (hi, lo) = if drawn[0].0.1 < drawn[1].0.1 { (&drawn[0], &drawn[1]) } else { (&drawn[1], &drawn[0]) };
        assert!((lo.0.1 - hi.0.1 - 1.0).abs() < 1e-9, "{stroke}: half the width apart: {drawn:?}");
        assert_eq!((hi.2, tone(hi.3), lo.2, tone(lo.3)), (1.0, above, 1.0, below), "{stroke}");
        assert!(drawn.iter().all(|l| l.4 == Dash::Solid && l.5 == Cap::Butt), "{stroke}: {drawn:?}");
    }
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
