//! What a page's paths paint, as fills ([`page_fills`]), drawings ([`crate::page_paths`]) and
//! ruled lines ([`crate::painted_rules`]).

use super::*;

/// A page whose content is `content`, with `resources`.
fn painted(content: &str, resources: Dict) -> Document {
    page_with(|doc| (Object::Ref(doc.add(Stream::flate(Dict::new(), content.as_bytes()))), resources))
}

fn fill_rects(doc: &Document) -> Vec<[f64; 4]> {
    page_fills(doc, 0).unwrap().iter().map(|f| f.rect).collect()
}

/// A path whose four points go out along two edges and back along one of them encloses nothing:
/// it is not a box, however upright its edges are.
#[test]
fn a_path_back_along_its_own_edge_is_no_fill() {
    let doc = painted("0 g 0 0 m 20 0 l 20 20 l 20 0 l h f 100 100 m 120 100 l 120 120 l 100 120 l h f", Dict::new());
    assert_eq!(fill_rects(&doc), [[100.0, 100.0, 120.0, 120.0]], "only the real box is a fill");
}

/// A soft mask can hide a box however opaque its fill: the box is left out while the mask is in
/// force, and read again once `/SMask /None` takes it away or `Q` restores the unmasked state.
#[test]
fn fills_under_a_soft_mask_are_left_out() {
    let mask: Dict = [(b"S".to_vec(), Object::name("Luminosity"))].into_iter().collect();
    let gs = |v: Object| Object::Dict([(b"SMask".to_vec(), v), (b"ca".to_vec(), Object::Real(1.0))].into_iter().collect());
    let ext: Dict = [(b"Mask".to_vec(), gs(Object::Dict(mask))), (b"Clear".to_vec(), gs(Object::name("None")))].into_iter().collect();
    let resources: Dict = [(b"ExtGState".to_vec(), Object::Dict(ext))].into_iter().collect();
    let doc = painted("0 0 1 rg q /Mask gs 10 10 50 50 re f Q 100 10 50 50 re f /Mask gs 10 100 50 50 re f /Clear gs 100 100 50 50 re f", resources);
    assert_eq!(fill_rects(&doc), [[100.0, 10.0, 150.0, 60.0], [100.0, 100.0, 150.0, 150.0]]);
}

/// A stroke reaches as far from its path as the transform stretches the line along each axis: a
/// line 2 wide under a transform nine times as tall reaches 9 points up and down, 1 across.
#[test]
fn a_stroked_drawing_is_widened_by_its_line_along_each_axis() {
    let doc = painted("q 1 0 0 9 0 0 cm 2 w 10 10 m 20 11 30 11 40 10 c S Q", Dict::new());
    let paths = crate::page_paths(&doc, 0).unwrap();
    assert_eq!(paths.iter().map(|p| p.rect).collect::<Vec<_>>(), [[9.0, 81.0, 41.0, 108.0]]);
}

/// `b` and `b*` close, fill and stroke the path, so their boxes are filled as `B`'s are; a box only
/// stroked (`s`) is not.
#[test]
fn boxes_closed_filled_and_stroked_are_fills() {
    let doc = painted("0 0 1 rg 10 10 40 40 re b 100 10 m 140 10 l 140 50 l 100 50 l b* 10 100 40 40 re s", Dict::new());
    assert_eq!(fill_rects(&doc), [[10.0, 10.0, 50.0, 50.0], [100.0, 10.0, 140.0, 50.0]]);
}

/// A box inside another, filled even-odd or running the other way round under the nonzero rule,
/// is a hole: neither box is a fill, as each would paint its hole. Boxes side by side, and a box
/// inside one running the same way round under the nonzero rule, paint all of their area.
#[test]
fn a_box_with_a_hole_in_it_is_no_fill() {
    let fills = |content: &str| fill_rects(&painted(&format!("0 0 1 rg {content}"), Dict::new()));
    assert!(fills("0 0 100 100 re 30 30 40 40 re f*").is_empty(), "even-odd");
    assert!(fills("0 0 100 100 re 70 30 -40 40 re f").is_empty(), "nonzero, the inner box the other way round");
    assert!(fills("0 0 100 100 re 30 30 40 40 re 30 30 40 40 re B*").is_empty(), "even-odd, a box twice");
    assert_eq!(fills("0 0 100 100 re 30 30 40 40 re f"), [[0.0, 0.0, 100.0, 100.0], [30.0, 30.0, 70.0, 70.0]], "nonzero, the same way round");
    assert_eq!(fills("0 0 50 50 re 50 0 50 50 re f*"), [[0.0, 0.0, 50.0, 50.0], [50.0, 0.0, 100.0, 50.0]], "side by side");
}

/// A clipping path limits what is painted after it: a rectangle cuts the fills and drawings to
/// its box, a curved clip leaves a fill's painted area unknown so the fill is left out, and `Q`
/// lifts the clip.
#[test]
fn fills_and_drawings_respect_clipping_paths() {
    let doc = painted("q 0 0 20 20 re W n 0 0 1 rg 0 0 100 100 re f 0 0 m 50 50 100 0 c f Q 200 0 100 100 re f", Dict::new());
    assert_eq!(fill_rects(&doc), [[0.0, 0.0, 20.0, 20.0], [200.0, 0.0, 300.0, 100.0]]);
    assert_eq!(crate::page_paths(&doc, 0).unwrap().iter().map(|p| p.rect).collect::<Vec<_>>(), [[0.0, 0.0, 20.0, 20.0]]);
    let curved = painted("0 0 m 50 100 100 0 c h W n 0 0 1 rg 0 0 100 100 re f", Dict::new());
    assert!(fill_rects(&curved).is_empty(), "the curve clips to less than its box");
}

/// A graphics state dictionary sets a stroke's width (`LW`) as `w` does, and one that makes
/// strokes fully transparent (`CA` 0) leaves them out: they paint nothing, so they are no border.
#[test]
fn ruled_lines_follow_the_graphics_state_dictionary() {
    let gs = |k: &[u8], v: f64| Object::Dict([(k.to_vec(), Object::Real(v))].into_iter().collect());
    let ext: Dict = [(b"Wide".to_vec(), gs(b"LW", 4.0)), (b"Clear".to_vec(), gs(b"CA", 0.0))].into_iter().collect();
    let resources: Dict = [(b"ExtGState".to_vec(), Object::Dict(ext))].into_iter().collect();
    let doc = painted("q /Wide gs 10 10 m 100 10 l S Q 10 20 m 100 20 l S q /Clear gs 10 30 m 100 30 l S Q", resources);
    let rules: Vec<([f64; 4], f64)> = crate::painted_rules(&doc, 0).unwrap().iter().map(|r| (r.rect, r.width)).collect();
    assert_eq!(rules, [([10.0, 10.0, 100.0, 10.0], 4.0), ([10.0, 20.0, 100.0, 20.0], 1.0)]);
}

/// A ruled line is as thick as the transform makes the line across it: under a transform nine
/// times as wide as tall, a line 2 wide is 2 thick running across and 18 running up.
#[test]
fn ruled_lines_are_as_thick_as_the_line_across_them() {
    let doc = painted("q 9 0 0 1 0 0 cm 2 w 1 10 m 11 10 l S 5 20 m 5 40 l S Q 3 w 0 50 m 50 50 l S", Dict::new());
    let rules: Vec<([f64; 4], f64)> = crate::painted_rules(&doc, 0).unwrap().iter().map(|r| (r.rect, r.width)).collect();
    assert_eq!(rules, [([9.0, 10.0, 99.0, 10.0], 2.0), ([45.0, 20.0, 45.0, 40.0], 18.0), ([0.0, 50.0, 50.0, 50.0], 3.0)]);
}

/// A thin bar filled and stroked (`B`) keeps its fill as a rule of its own, in the fill colour,
/// beside the rules its stroke draws.
#[test]
fn a_thin_bar_filled_and_stroked_keeps_its_fill() {
    let doc = painted("1 0 0 rg 0 0 1 RG 0 w 10 10 40 1 re B", Dict::new());
    let rules: Vec<([f64; 4], Option<[f64; 3]>)> = crate::painted_rules(&doc, 0).unwrap().iter().map(|r| (r.rect, r.color)).collect();
    assert_eq!(
        rules,
        [
            ([10.0, 10.0, 50.0, 11.0], Some([1.0, 0.0, 0.0])),
            ([10.0, 10.0, 50.0, 10.0], Some([0.0, 0.0, 1.0])),
            ([10.0, 11.0, 50.0, 11.0], Some([0.0, 0.0, 1.0])),
        ]
    );
}

/// DeviceCMYK starts at black (`[0 0 0 1]`, ISO 32000-2 §8.6.8), named directly or through the
/// resources, until a colour is set in it.
#[test]
fn device_cmyk_starts_at_black() {
    let spaces: Dict = [(b"CS0".to_vec(), Object::name("DeviceCMYK"))].into_iter().collect();
    let resources: Dict = [(b"ColorSpace".to_vec(), Object::Dict(spaces))].into_iter().collect();
    let doc = painted("/DeviceCMYK cs 10 10 50 50 re f /CS0 cs 100 10 50 50 re f 0 0 0 0 scn 200 10 50 50 re f", resources);
    let colors: Vec<[f64; 3]> = page_fills(&doc, 0).unwrap().iter().map(|f| f.color).collect();
    assert_eq!(colors, [[0.0; 3], [0.0; 3], [1.0; 3]]);
}

/// `/RGB` in `cs` is a name in the page's colour spaces when the page defines it (here a palette
/// of one red), not the inline-image abbreviation for DeviceRGB; undefined, it still is that.
#[test]
fn an_abbreviated_name_in_cs_is_the_resources_first() {
    let palette = Object::Array(vec![
        Object::name("Indexed"),
        Object::name("DeviceRGB"),
        Object::Int(0),
        Object::String(pdfcraft_cos::PdfString::literal(b"\xff\x00\x00".to_vec())),
    ]);
    let spaces: Dict = [(b"RGB".to_vec(), palette)].into_iter().collect();
    let resources: Dict = [(b"ColorSpace".to_vec(), Object::Dict(spaces))].into_iter().collect();
    let doc = painted("/RGB cs 0 scn 10 10 50 50 re f", resources);
    assert_eq!(page_fills(&doc, 0).unwrap().iter().map(|f| f.color).collect::<Vec<_>>(), [[1.0, 0.0, 0.0]]);
    let plain = painted("/RGB cs 0 1 0 scn 10 10 50 50 re f", Dict::new());
    assert_eq!(page_fills(&plain, 0).unwrap().iter().map(|f| f.color).collect::<Vec<_>>(), [[0.0, 1.0, 0.0]]);
}
