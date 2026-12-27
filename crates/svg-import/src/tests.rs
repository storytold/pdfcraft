// Written for pdfcraft; every fixture is hand-written.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use super::*;

const HEAD: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="200" height="100" viewBox="0 0 200 100">"#;

fn svg(body: &str) -> Vec<u8> {
    format!("{HEAD}{body}</svg>").into_bytes()
}

/// The imported drawing added to a fresh document: the document and its root form.
fn added(body: &str) -> (Document, ObjRef, ImportedSvg) {
    let imported = import(&svg(body)).expect("fixture imports");
    let mut doc = Document::new_empty();
    let root = imported.add_to(&mut doc);
    (doc, root, imported)
}

fn content(doc: &Document, form: ObjRef) -> String {
    match &*doc.get(form) {
        Object::Stream(s) => String::from_utf8_lossy(&s.decoded().expect("decodes")).into_owned(),
        other => panic!("not a stream: {other:?}"),
    }
}

fn form_dict(doc: &Document, form: ObjRef) -> Dict {
    match &*doc.get(form) {
        Object::Stream(s) => s.dict.clone(),
        other => panic!("not a stream: {other:?}"),
    }
}

/// The first object of `kind` (`/Type` or `/ShadingType` etc. is checked by `want`) under a
/// resource category of the root form.
fn resource(doc: &Document, form: ObjRef, category: &[u8]) -> Vec<Object> {
    let d = form_dict(doc, form);
    let res = doc.resolve(d.get(b"Resources").expect("resources")).as_dict().cloned().expect("dict");
    let sub = doc.resolve(res.get(category).expect("category")).as_dict().cloned().expect("sub dict");
    sub.iter().map(|(_, v)| (*doc.resolve(v)).clone()).collect()
}

#[test]
fn a_filled_rectangle_is_a_form_with_the_viewport_as_its_box() {
    let (doc, root, imported) = added(r##"<rect x="10" y="20" width="50" height="30" fill="#ff0000"/>"##);
    assert_eq!(imported.size_px(), (200.0, 100.0));
    assert_eq!(imported.natural_size_pt(), (150.0, 75.0));
    let d = form_dict(&doc, root);
    assert_eq!(d.name(b"Subtype"), Some(&b"Form"[..]));
    let bbox: Vec<f64> = d.get(b"BBox").and_then(Object::as_array).expect("bbox").iter().filter_map(Object::as_f64).collect();
    assert_eq!(bbox, vec![0.0, 0.0, 200.0, 100.0]);
    let c = content(&doc, root);
    assert!(c.contains("1 0 0 rg"), "{c}");
    assert!(c.contains("1 0 0 -1 0 100 cm"), "y is flipped into PDF space: {c}");
    assert!(c.contains("\nf\n"), "{c}");
    assert!(imported.notes().is_empty());
}

#[test]
fn a_stroke_carries_width_cap_join_miter_and_dashes() {
    let (doc, root, _) = added(
        r##"<path d="M10 10 L90 10" fill="none" stroke="#0000ff" stroke-width="4" stroke-linecap="round" stroke-linejoin="bevel" stroke-dasharray="5 3" stroke-dashoffset="1"/>"##,
    );
    let c = content(&doc, root);
    for needle in ["0 0 1 RG", "4 w", "1 J", "2 j", "[5 3 ] 1 d", "\nS\n"] {
        assert!(c.contains(needle), "missing {needle:?} in {c}");
    }
}

#[test]
fn a_linear_gradient_is_an_axial_shading_pattern_with_a_stitched_function() {
    let (doc, root, _) = added(
        r#"<defs><linearGradient id="g" x1="0" y1="0" x2="1" y2="0"><stop offset="0" stop-color="red"/><stop offset="0.5" stop-color="lime"/><stop offset="1" stop-color="blue"/></linearGradient></defs><rect width="200" height="100" fill="url(#g)"/>"#,
    );
    let patterns = resource(&doc, root, b"Pattern");
    let Some(Object::Dict(p)) = patterns.first() else { panic!("pattern is a dict: {patterns:?}") };
    assert_eq!(p.get(b"PatternType").and_then(Object::as_int), Some(2));
    let sh = doc.resolve(p.get(b"Shading").expect("shading")).as_dict().cloned().expect("dict");
    assert_eq!(sh.get(b"ShadingType").and_then(Object::as_int), Some(2));
    let f = doc.resolve(sh.get(b"Function").expect("function")).as_dict().cloned().expect("dict");
    assert_eq!(f.get(b"FunctionType").and_then(Object::as_int), Some(3));
    assert!(content(&doc, root).contains("/Pattern cs"));
}

#[test]
fn a_radial_gradient_keeps_its_focal_radius() {
    let (doc, root, _) = added(
        r#"<defs><radialGradient id="g" cx="0.5" cy="0.5" r="0.5" fr="0.25"><stop offset="0" stop-color="white"/><stop offset="1" stop-color="black"/></radialGradient></defs><rect width="200" height="100" fill="url(#g)"/>"#,
    );
    let Some(Object::Dict(p)) = resource(&doc, root, b"Pattern").first().cloned() else { panic!("no pattern") };
    let sh = doc.resolve(p.get(b"Shading").expect("shading")).as_dict().cloned().expect("dict");
    let coords: Vec<f64> = sh.get(b"Coords").and_then(Object::as_array).map(|a| a.iter().filter_map(Object::as_f64).collect()).unwrap_or_default();
    assert_eq!(coords.len(), 6, "{coords:?}");
    assert!(coords[2] > 0.0 && coords[2] < coords[5], "inner radius {coords:?}");
}

#[test]
fn a_blend_mode_inside_a_hard_clip_stays_inside_the_clipped_layer() {
    let (doc, root, _) = added(
        r#"<defs><clipPath id="c"><rect width="100" height="50"/></clipPath></defs><rect width="200" height="100" fill="yellow"/><g clip-path="url(#c)"><rect width="200" height="100" fill="blue" style="mix-blend-mode:multiply"/></g>"#,
    );
    let c = content(&doc, root);
    assert!(c.contains(" Do") && !c.contains("W n"), "the clipped group is drawn as its own layer: {c}");
}

#[test]
fn a_radial_gradient_is_a_radial_shading() {
    let (doc, root, _) = added(
        r#"<defs><radialGradient id="g" cx="0.5" cy="0.5" r="0.5"><stop offset="0" stop-color="white"/><stop offset="1" stop-color="black"/></radialGradient></defs><rect width="200" height="100" fill="url(#g)"/>"#,
    );
    let Some(Object::Dict(p)) = resource(&doc, root, b"Pattern").first().cloned() else { panic!("no pattern") };
    let sh = doc.resolve(p.get(b"Shading").expect("shading")).as_dict().cloned().expect("dict");
    assert_eq!(sh.get(b"ShadingType").and_then(Object::as_int), Some(3));
}

#[test]
fn varying_stop_opacity_becomes_a_luminosity_soft_mask() {
    let (doc, root, _) = added(
        r#"<defs><linearGradient id="g"><stop offset="0" stop-color="red" stop-opacity="1"/><stop offset="1" stop-color="red" stop-opacity="0"/></linearGradient></defs><rect width="200" height="100" fill="url(#g)"/>"#,
    );
    let states = resource(&doc, root, b"ExtGState");
    let has_smask = states.iter().any(|s| matches!(s, Object::Dict(d) if d.get(b"SMask").is_some()));
    assert!(has_smask, "{states:?}");
}

#[test]
fn a_repeating_gradient_is_unrolled_over_whole_periods() {
    let (doc, root, imported) = added(
        r#"<defs><linearGradient id="g" x1="0" x2="0.25" y1="0" y2="0" spreadMethod="repeat"><stop offset="0" stop-color="red"/><stop offset="1" stop-color="blue"/></linearGradient></defs><rect width="200" height="100" fill="url(#g)"/>"#,
    );
    let Some(Object::Dict(p)) = resource(&doc, root, b"Pattern").first().cloned() else { panic!("no pattern") };
    let sh = doc.resolve(p.get(b"Shading").expect("shading")).as_dict().cloned().expect("dict");
    let domain: Vec<f64> = sh.get(b"Domain").and_then(Object::as_array).expect("domain").iter().filter_map(Object::as_f64).collect();
    assert!(domain[1] - domain[0] >= 4.0, "{domain:?}");
    assert!(imported.notes().is_empty());
}

#[test]
fn a_repeat_over_too_many_periods_is_not_unrolled() {
    let (doc, root, imported) = added(
        r##"<defs><linearGradient id="g" x1="0" x2="0.001" y1="0" y2="0" spreadMethod="repeat"><stop offset="0" stop-color="red"/><stop offset="1" stop-color="blue"/></linearGradient></defs><rect width="200" height="100" fill="url(#g)"/>"##,
    );
    let mut widest = 0.0_f64;
    for pat in resource(&doc, root, b"Pattern") {
        let Object::Dict(p) = pat else { continue };
        let Some(sh) = p.get(b"Shading").map(|s| doc.resolve(s)).and_then(|s| s.as_dict().cloned()) else { continue };
        let domain: Vec<f64> =
            sh.get(b"Domain").and_then(Object::as_array).map(|d| d.iter().filter_map(Object::as_f64).collect()).unwrap_or_default();
        if let [lo, hi] = domain[..] {
            widest = widest.max(hi - lo);
        }
    }
    assert!(widest <= 64.0, "unrolled over {widest} periods");
    assert_eq!(imported.notes().approximated.get(&SvgFeature::GradientSpread), Some(&1));
}

#[test]
fn an_svg_pattern_is_a_tiling_pattern() {
    let (doc, root, _) = added(
        r#"<defs><pattern id="p" width="20" height="20" patternUnits="userSpaceOnUse"><circle cx="10" cy="10" r="5" fill="green"/></pattern></defs><rect width="200" height="100" fill="url(#p)"/>"#,
    );
    let patterns = resource(&doc, root, b"Pattern");
    let Some(Object::Stream(s)) = patterns.first() else { panic!("tiling pattern is a stream: {patterns:?}") };
    assert_eq!(s.dict.get(b"PatternType").and_then(Object::as_int), Some(1));
    assert_eq!(s.dict.get(b"XStep").and_then(Object::as_f64), Some(20.0));
}

#[test]
fn a_rectangular_clip_path_is_a_hard_clip() {
    let (doc, root, _) = added(
        r#"<defs><clipPath id="c"><rect x="0" y="0" width="50" height="50"/></clipPath></defs><rect width="200" height="100" fill="blue" clip-path="url(#c)"/>"#,
    );
    let c = content(&doc, root);
    assert!(c.contains("W n"), "{c}");
}

#[test]
fn group_opacity_and_blend_mode_make_an_isolated_layer() {
    let (doc, root, _) = added(
        r#"<g opacity="0.5" style="mix-blend-mode:multiply"><rect width="100" height="100" fill="red"/><rect x="50" width="100" height="100" fill="blue"/></g>"#,
    );
    let states = resource(&doc, root, b"ExtGState");
    let Some(Object::Dict(gs)) = states.first() else { panic!("{states:?}") };
    assert_eq!(gs.get(b"ca").and_then(Object::as_f64), Some(0.5));
    assert_eq!(gs.name(b"BM"), Some(&b"Multiply"[..]));
    let form = form_dict(&doc, root);
    let Some(Object::Dict(group)) = form.get(b"Group") else { panic!("a blend mode isolates the drawing") };
    assert!(matches!(group.get(b"I"), Some(Object::Bool(true))), "{group:?}");
}

#[test]
fn a_mask_becomes_a_soft_mask() {
    let (doc, root, imported) = added(
        r#"<defs><mask id="m"><rect width="200" height="100" fill="white"/></mask></defs><rect width="200" height="100" fill="red" mask="url(#m)"/>"#,
    );
    let states = resource(&doc, root, b"ExtGState");
    assert!(states.iter().any(|s| matches!(s, Object::Dict(d) if d.get(b"SMask").is_some())), "{states:?}");
    assert_eq!(imported.notes().approximated.get(&SvgFeature::LuminanceMask), Some(&1));
}

#[test]
fn what_is_not_carried_is_counted_not_dropped_silently() {
    let (_, _, imported) = added(
        r#"<defs><filter id="f"><feGaussianBlur stdDeviation="2"/></filter></defs><text x="10" y="20">hi</text><rect width="10" height="10" filter="url(#f)"/><image href="data:image/png;base64,iVBORw0KGgo=" width="10" height="10"/><image href="other.png" width="10" height="10"/>"#,
    );
    let n = imported.notes();
    assert_eq!(n.skipped.get(&SvgFeature::Text), Some(&1));
    assert_eq!(n.skipped.get(&SvgFeature::Filter), Some(&1));
    assert_eq!(n.skipped.get(&SvgFeature::RasterImage), Some(&2));
    assert!(n.summary().starts_with("not carried: "), "{}", n.summary());
}

#[test]
fn objects_are_renumbered_into_the_document_after_its_existing_ones() {
    let mut doc = Document::new_empty();
    let before = doc.add(Object::Int(7));
    let imported = import(&svg(r##"<rect width="200" height="100" fill="url(#g)"/><defs><linearGradient id="g"><stop offset="0" stop-color="red"/><stop offset="1" stop-color="blue"/></linearGradient></defs>"##)).expect("imports");
    let root = imported.add_to(&mut doc);
    assert!(root.num > before.num);
    // Every reference inside the drawing points at an object that exists and is not null.
    let patterns = resource(&doc, root, b"Pattern");
    assert!(matches!(patterns.first(), Some(Object::Dict(_))));
}

#[test]
fn input_that_is_not_an_svg_is_refused() {
    assert!(matches!(import(b"not xml"), Err(SvgImportError::Svg(_))));
    assert!(matches!(
        import(br#"<svg xmlns="http://www.w3.org/2000/svg" width="0" height="10"/>"#),
        Err(SvgImportError::Svg(_) | SvgImportError::BadSize(..))
    ));
}

#[test]
fn a_drawing_nested_past_the_limit_is_refused_not_walked() {
    let mut body = String::new();
    for _ in 0..400 {
        body.push_str("<g>");
    }
    body.push_str(r#"<rect width="1" height="1"/>"#);
    for _ in 0..400 {
        body.push_str("</g>");
    }
    assert!(matches!(import(&svg(&body)), Err(SvgImportError::Svg(_))));
}

#[test]
fn entity_bombs_are_refused() {
    let bomb = r#"<?xml version="1.0"?><!DOCTYPE svg [<!ENTITY a "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"><!ENTITY b "&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;"><!ENTITY c "&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;"><!ENTITY d "&c;&c;&c;&c;&c;&c;&c;&c;&c;&c;&c;&c;&c;&c;&c;&c;&c;&c;&c;&c;&c;&c;&c;&c;&c;&c;&c;&c;&c;&c;&c;&c;"><!ENTITY e "&d;&d;&d;&d;&d;&d;&d;&d;&d;&d;&d;&d;&d;&d;&d;&d;&d;&d;&d;&d;&d;&d;&d;&d;&d;&d;&d;&d;&d;&d;&d;&d;"><!ENTITY f "&e;&e;&e;&e;&e;&e;&e;&e;&e;&e;&e;&e;&e;&e;&e;&e;&e;&e;&e;&e;&e;&e;&e;&e;&e;&e;&e;&e;&e;&e;&e;&e;">]><svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><text>&f;</text></svg>"#;
    let err = import(bomb.as_bytes()).unwrap_err();
    assert!(matches!(err, SvgImportError::Svg(ref m) if m.contains("entities expand")), "{err:?}");
}

#[test]
fn a_harmless_doctype_is_accepted() {
    let plain = svg("<rect width='10' height='10'/>");
    assert!(import(&plain).is_ok());
    let doctype = r#"<?xml version="1.0"?><!DOCTYPE svg PUBLIC "-//W3C//DTD SVG 1.1//EN" "http://www.w3.org/Graphics/SVG/1.1/DTD/svg11.dtd">"#;
    let with = format!("{doctype}{}", String::from_utf8(plain).unwrap());
    let done = import(with.as_bytes());
    assert!(done.is_ok(), "{:?}", done.err());
}

#[test]
fn the_entity_limit_fires_before_the_use_scan_reads_the_document() {
    // Past the entity limit (84 MB) and past the `use` limit: the entity error must be the one
    // reported, because the bounded preflight comes first.
    let mut doctype = String::from(r#"<!ENTITY a "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa">"#);
    for (prev, next) in ["abcd".chars().zip("bcde".chars())].into_iter().flatten() {
        doctype.push_str(&format!(r#"<!ENTITY {next} "{}">"#, format!("&{prev};").repeat(32)));
    }
    let mut body = String::from(r#"<g id="g0"><rect width="1" height="1"/></g>"#);
    for level in 1..=12 {
        body.push_str(&format!(r#"<g id="g{level}">{}</g>"#, format!(r##"<use href="#g{}"/>"##, level - 1).repeat(10)));
    }
    body.push_str(r##"<use href="#g12"/><desc>&e;</desc>"##);
    let text = format!("<?xml version=\"1.0\"?><!DOCTYPE svg [{doctype}]>{HEAD}{body}</svg>");
    let err = import(text.as_bytes()).unwrap_err();
    assert!(matches!(err, SvgImportError::Svg(ref m) if m.contains("entities expand")), "{err:?}");
}

#[test]
fn a_gzipped_svg_is_read() {
    // SVGZ: gzip of a one-rect drawing, stored (not compressed) blocks are valid gzip too.
    let plain = svg(r#"<rect width="10" height="10"/>"#);
    let mut gz = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 255];
    let len = u16::try_from(plain.len()).expect("small");
    gz.extend([1, len as u8, (len >> 8) as u8, !len as u8, (!len >> 8) as u8]);
    gz.extend(&plain);
    let crc = {
        let mut table = [0u32; 256];
        for (i, slot) in table.iter_mut().enumerate() {
            let mut c = i as u32;
            for _ in 0..8 {
                c = if c & 1 == 1 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            }
            *slot = c;
        }
        !plain.iter().fold(!0u32, |c, b| table[((c ^ u32::from(*b)) & 0xff) as usize] ^ (c >> 8))
    };
    gz.extend(crc.to_le_bytes());
    gz.extend((plain.len() as u32).to_le_bytes());
    let imported = import(&gz).expect("svgz imports");
    assert_eq!(imported.size_px(), (200.0, 100.0));
}

fn rect_obj(r: [f64; 4]) -> Object {
    Object::Array(r.iter().map(|v| Object::Real(*v)).collect())
}

/// A one-page document built by hand: catalog, page tree and a page with `extra` entries.
fn page_with(media: [f64; 4], extra: &[(&[u8], Object)]) -> Document {
    let mut doc = Document::new_empty();
    let pages = doc.add(Object::Dict(Dict::new()));
    let mut page = Dict::new();
    page.set(b"Type".to_vec(), Object::name("Page"));
    page.set(b"Parent".to_vec(), Object::Ref(pages));
    page.set(b"MediaBox".to_vec(), rect_obj(media));
    page.set(b"Resources".to_vec(), Object::Dict(Dict::new()));
    for (k, v) in extra {
        page.set(k.to_vec(), v.clone());
    }
    let page = doc.add(Object::Dict(page));
    let mut tree = Dict::new();
    tree.set(b"Type".to_vec(), Object::name("Pages"));
    tree.set(b"Kids".to_vec(), Object::Array(vec![Object::Ref(page)]));
    tree.set(b"Count".to_vec(), Object::Int(1));
    doc.update_dict(pages, |d| *d = tree).unwrap();
    let mut catalog = Dict::new();
    catalog.set(b"Type".to_vec(), Object::name("Catalog"));
    catalog.set(b"Pages".to_vec(), Object::Ref(pages));
    let catalog = doc.add(Object::Dict(catalog));
    doc.trailer_mut().set(b"Root".to_vec(), Object::Ref(catalog));
    doc
}

fn page_doc(w: f64, h: f64, rotate: i64) -> Document {
    page_with([0.0, 0.0, w, h], &[(b"Rotate", Object::Int(rotate))])
}

fn page_content(doc: &Document) -> String {
    let page = pdfcraft_model::pages(doc).swap_remove(0);
    let parts = match page.dict.get(b"Contents").map(|c| (*doc.resolve(c)).clone()) {
        Some(Object::Array(a)) => a,
        Some(other) => vec![other],
        None => Vec::new(),
    };
    let mut out = String::new();
    for part in &parts {
        if let Object::Stream(s) = &*doc.resolve(part) {
            out.push_str(&String::from_utf8_lossy(&s.decoded().unwrap_or_default()));
        }
    }
    out
}

#[test]
fn a_drawing_is_placed_on_a_page_in_the_box_asked_for() {
    let mut doc = page_doc(300.0, 400.0, 0);
    let imported = import(&svg("<rect width='200' height='100'/>")).unwrap();
    let rect = place_svg(&mut doc, 0, Some([10.0, 20.0, 110.0, 70.0]), &imported).unwrap();
    assert_eq!(rect, [10.0, 20.0, 110.0, 70.0]);
    let text = page_content(&doc);
    assert!(text.contains("0.5 0 0 0.5 10 20 cm\n/PCSvg Do"), "{text}");
    let page = pdfcraft_model::pages(&doc).swap_remove(0);
    let res = doc.resolve(page.dict.get(b"Resources").unwrap());
    let xo = doc.resolve(res.as_dict().unwrap().get(b"XObject").unwrap());
    assert!(xo.as_dict().unwrap().get(b"PCSvg").is_some());
}

#[test]
fn without_a_box_the_drawing_is_centred_and_shrunk_to_fit() {
    let mut doc = page_doc(100.0, 100.0, 0);
    let imported = import(&svg("<rect width='200' height='100'/>")).unwrap();
    let rect = place_svg(&mut doc, 0, None, &imported).unwrap();
    assert_eq!(rect, [10.0, 30.0, 90.0, 70.0]);
}

#[test]
fn a_small_drawing_keeps_its_natural_size_when_centred() {
    let mut doc = page_doc(300.0, 400.0, 0);
    let small = br#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20"><rect width="40" height="20"/></svg>"#;
    let imported = import(small).unwrap();
    let rect = place_svg(&mut doc, 0, None, &imported).unwrap();
    assert_eq!(rect, [135.0, 192.5, 165.0, 207.5]);
}

#[test]
fn a_turned_page_gets_the_drawing_upright_as_displayed() {
    let mut doc = page_doc(300.0, 400.0, 90);
    let imported = import(&svg("<rect width='200' height='100'/>")).unwrap();
    place_svg(&mut doc, 0, Some([0.0, 0.0, 200.0, 100.0]), &imported).unwrap();
    // Displayed width runs up the page's own y axis: the matrix turns the drawing a quarter.
    assert!(page_content(&doc).contains("0 1 -1 0"), "{}", page_content(&doc));
}

#[test]
fn a_second_drawing_on_a_page_gets_its_own_resource_name() {
    let mut doc = page_doc(300.0, 400.0, 0);
    let imported = import(&svg("<rect width='200' height='100'/>")).unwrap();
    place_svg(&mut doc, 0, None, &imported).unwrap();
    place_svg(&mut doc, 0, None, &imported).unwrap();
    let text = page_content(&doc);
    assert!(text.contains("/PCSvg Do") && text.contains("/PCSvg1 Do"), "{text}");
}

#[test]
fn an_empty_box_or_a_missing_page_is_refused_and_changes_nothing() {
    let mut doc = page_doc(300.0, 400.0, 0);
    let imported = import(&svg("<rect width='200' height='100'/>")).unwrap();
    assert!(place_svg(&mut doc, 0, Some([5.0, 5.0, 5.0, 50.0]), &imported).is_err());
    assert!(place_svg(&mut doc, 0, Some([0.0, 0.0, f64::NAN, 50.0]), &imported).is_err());
    assert!(place_svg(&mut doc, 3, None, &imported).is_err());
    assert_eq!(page_content(&doc), "");
}

#[test]
fn a_half_turned_page_moves_the_drawing_back_onto_the_page() {
    let mut doc = page_doc(300.0, 400.0, 180);
    let imported = import(&svg("<rect width='200' height='100'/>")).unwrap();
    place_svg(&mut doc, 0, Some([0.0, 0.0, 200.0, 100.0]), &imported).unwrap();
    assert!(page_content(&doc).contains("-1 0 0 -1 300 400 cm"), "{}", page_content(&doc));
}

#[test]
fn a_drawing_with_too_many_elements_is_refused() {
    let body = "<g/>".repeat(500_001);
    assert!(import(&svg(&body)).is_err());
}

#[test]
fn a_cropped_page_takes_the_drawing_inside_the_crop_box() {
    let mut doc = page_with([0.0, 0.0, 300.0, 400.0], &[(b"CropBox", rect_obj([50.0, 60.0, 250.0, 360.0]))]);
    let imported = import(&svg("<rect width='200' height='100'/>")).unwrap();
    place_svg(&mut doc, 0, Some([0.0, 0.0, 200.0, 100.0]), &imported).unwrap();
    // The displayed page starts at the crop box's corner, so the drawing is moved there.
    assert!(page_content(&doc).contains("1 0 0 1 50 60 cm"), "{}", page_content(&doc));
}

#[test]
fn a_page_with_a_user_unit_gets_the_drawing_in_displayed_points() {
    let mut doc = page_with([0.0, 0.0, 150.0, 200.0], &[(b"UserUnit", Object::Real(2.0))]);
    let imported = import(&svg("<rect width='200' height='100'/>")).unwrap();
    let rect = place_svg(&mut doc, 0, Some([0.0, 0.0, 200.0, 100.0]), &imported).unwrap();
    assert_eq!(rect, [0.0, 0.0, 200.0, 100.0]);
    // 200 displayed points are 100 user-space units.
    assert!(page_content(&doc).contains("0.5 0 0 0.5 0 0 cm"), "{}", page_content(&doc));
}

#[test]
fn a_big_viewbox_scaled_down_keeps_its_tiny_matrix_and_its_large_coordinates() {
    // A map-sized drawing: the root form's scale is 1e-6 and the points run to 4e6.
    let big = br#"<svg xmlns="http://www.w3.org/2000/svg" width="200" height="100" viewBox="0 0 200000000 100000000"><rect x="1234567.5" y="2" width="4000000" height="3000000"/></svg>"#;
    let imported = import(big).unwrap();
    let mut doc = Document::new_empty();
    let root = imported.add_to(&mut doc);
    let text = content(&doc, root);
    assert!(text.contains("0.000001 0 0 -0.000001"), "{text}");
    assert!(text.contains("1234567.5"), "{text}");
}

#[test]
fn many_shapes_with_one_gradient_share_one_stop_function() {
    let mut body = String::from(
        r##"<defs><linearGradient id="g"><stop offset="0" stop-color="red"/><stop offset="0.3" stop-color="lime"/><stop offset="0.6" stop-color="blue"/><stop offset="1" stop-color="red"/></linearGradient></defs>"##,
    );
    for i in 0..20 {
        body.push_str(&format!(r##"<rect x="{i}" width="5" height="5" fill="url(#g)"/>"##));
    }
    let (doc, root, _) = added(&body);
    let mut functions = std::collections::BTreeSet::new();
    let patterns = resource(&doc, root, b"Pattern");
    assert_eq!(patterns.len(), 20);
    for pat in patterns {
        let Object::Dict(p) = pat else { panic!("pattern") };
        let sh = doc.resolve(p.get(b"Shading").unwrap()).as_dict().cloned().unwrap();
        match sh.get(b"Function") {
            Some(Object::Ref(r)) => functions.insert(r.num),
            other => panic!("the function is written inline in every shading: {other:?}"),
        };
    }
    assert_eq!(functions.len(), 1);
}

#[test]
fn a_large_object_is_charged_by_what_it_weighs() {
    // Nothing is rejected here, but the object table has to see more than 64 bytes per object.
    let mut table = objects::ObjectTable::default();
    let big = Object::Array(vec![Object::Real(0.5); 1_000_000]);
    table.push(big).unwrap();
    assert!(table.bytes > 1_000_000, "charged {}", table.bytes);
}

#[test]
fn a_stream_is_charged_for_the_bytes_it_expands_to() {
    let mut table = objects::ObjectTable::default();
    let zeros = vec![0u8; MAX_CONTENT_BYTES + 1024];
    let err = table.push_stream(Dict::new(), &zeros, 0).unwrap_err();
    assert!(matches!(err, SvgImportError::TooComplex { .. }), "{err:?}");
}

#[test]
fn the_object_count_is_capped() {
    let mut table = objects::ObjectTable::default();
    let mut refused = None;
    for _ in 0..=MAX_OBJECTS {
        if let Err(e) = table.push(Object::Null) {
            refused = Some(e);
            break;
        }
    }
    let err = refused.expect("the cap is reached");
    assert!(matches!(err, SvgImportError::TooComplex { .. }));
    assert!(err.to_string().contains("objects"), "{err}");
}

#[test]
fn clip_paths_used_many_times_are_charged_to_the_budget() {
    // One clip of about 200 KB of path data, applied by 400 uses of one group: the clip operators
    // alone are far past the budget, though no path is ever drawn inside the clip.
    let mut d = String::from("M0 0");
    for i in 0..20_000 {
        d.push_str(&format!(" L{} {}", i % 190 + 3, (i * 7) % 90 + 3));
    }
    d.push_str(" Z");
    let mut body = format!(
        r#"<defs><clipPath id="c"><path d="{d}"/></clipPath><g id="u" clip-path="url(#c)"><rect width="1" height="1" fill="none"/></g></defs>"#
    );
    for _ in 0..400 {
        body.push_str(r##"<use href="#u"/>"##);
    }
    match import(&svg(&body)) {
        Err(e @ SvgImportError::TooComplex { .. }) => assert!(e.to_string().contains("too complex"), "{e}"),
        other => panic!("not refused: {:?}", other.map(|i| i.object_count())),
    }
}

#[test]
fn a_drawing_just_under_the_depth_limit_imports_on_a_small_stack() {
    let mut body = String::new();
    for _ in 0..120 {
        body.push_str(r#"<g opacity="0.9">"#);
    }
    body.push_str(r#"<rect width="1" height="1"/>"#);
    for _ in 0..120 {
        body.push_str("</g>");
    }
    let doc = svg(&body);
    // The caller's stack is small; the importer brings its own.
    let done = std::thread::Builder::new().stack_size(256 << 10).spawn(move || import(&doc).map(|i| i.object_count())).unwrap().join().unwrap();
    assert!(done.is_ok(), "{done:?}");
}

#[test]
fn a_gradient_with_many_stops_drawn_many_times_is_refused_by_the_budget() {
    let stops: String = (0..1000).map(|i| format!(r##"<stop offset="{}" stop-color="#{:06x}"/>"##, f64::from(i) / 1000.0, i * 4000)).collect();
    let rects = r##"<rect width="10" height="10" fill="url(#g)"/>"##.repeat(3000);
    let body = format!(r#"<defs><linearGradient id="g">{stops}</linearGradient></defs>{rects}"#);
    let err = import(&svg(&body)).unwrap_err();
    assert!(matches!(err, SvgImportError::TooComplex { .. }), "{err:?}");
}

#[test]
fn use_references_that_expand_to_billions_of_elements_are_refused_quickly() {
    let mut body = String::from(r#"<g id="g0"><rect width="1" height="1"/></g>"#);
    for level in 1..=12 {
        let uses = format!(r##"<use href="#g{}"/>"##, level - 1).repeat(10);
        body.push_str(&format!(r#"<g id="g{level}">{uses}</g>"#));
    }
    body.push_str(r##"<use href="#g12"/>"##);
    let text = String::from_utf8(svg(&body)).expect("utf-8");
    let (done, asked) = super::expand::scan(&text, 500_000);
    assert!(matches!(done, Err(SvgImportError::Svg(ref m)) if m.contains("expands")), "{done:?}");
    // Refusing is a walk of the XML, not of what it expands to: each of the 136 elements is sized
    // once and every other reference to it is answered from what was kept. Counting the work
    // asks the same of the walk as a time limit did, without failing on a busy machine.
    assert!(asked <= 140, "{asked} sizes asked for 136 elements");
    let err = import(text.as_bytes()).unwrap_err();
    assert!(matches!(err, SvgImportError::Svg(ref m) if m.contains("expands")), "{err:?}");
}

#[test]
fn the_expansion_scan_builds_no_xml_tree_past_the_node_limit() {
    let text = format!("{}{}</svg>", String::from_utf8_lossy(&svg("")).trim_end_matches("</svg>"), "<g/>".repeat(600));
    assert!(super::expand::check(&text, 500).is_err());
    assert!(super::expand::check(&text, 100_000).is_ok());
}

#[test]
fn the_unprefixed_href_decides_what_a_use_expands_to_whatever_the_attribute_order() {
    let mut body = String::from(r#"<g id="g0"><rect width="1" height="1"/></g><g id="empty"/>"#);
    for level in 1..=7 {
        let uses = format!(r##"<use xlink:href="#g{}" href="#empty"/>"##, level - 1).repeat(10);
        body.push_str(&format!(r#"<g id="g{level}">{uses}</g>"#));
    }
    body.push_str(r##"<use href="#g7"/>"##);
    let head = HEAD.replace("<svg ", r#"<svg xmlns:xlink="http://www.w3.org/1999/xlink" "#);
    let done = import(format!("{head}{body}</svg>").as_bytes());
    assert!(done.is_ok(), "{:?}", done.err());
}

/// A `use` fan-out of twelve levels, each `use` written as `attrs` with `{t}` the target id.
fn use_bomb(attrs: &str) -> Vec<u8> {
    let mut body = String::from(r#"<g id="g0"><rect width="1" height="1"/></g>"#);
    for level in 1..=12 {
        let uses = format!("<use {}/>", attrs.replace("{t}", &format!("g{}", level - 1))).repeat(10);
        body.push_str(&format!(r#"<g id="g{level}">{uses}</g>"#));
    }
    body.push_str(r##"<use href="#g12"/>"##);
    let head = HEAD.replace("<svg ", r#"<svg xmlns:xlink="http://www.w3.org/1999/xlink" "#);
    format!("{head}{body}</svg>").into_bytes()
}

#[test]
fn use_bombs_are_refused_however_the_reference_is_written() {
    for (what, attrs) in [("xlink:href alone", r##"xlink:href="#{t}""##), ("space before the #", r##"href=" #{t}""##)] {
        let err = import(&use_bomb(attrs)).unwrap_err();
        assert!(matches!(err, SvgImportError::Svg(ref m) if m.contains("expands")), "{what}: {err:?}");
    }
}

#[test]
fn a_use_bomb_without_any_namespace_is_refused_by_the_expansion_scan() {
    let text = String::from_utf8(use_bomb(r##"href="#{t}""##)).expect("utf8").replacen(r#" xmlns="http://www.w3.org/2000/svg""#, "", 1);
    assert!(!text.contains("2000/svg"), "{text}");
    let err = super::expand::check(&text, 500_000).unwrap_err();
    assert!(matches!(err, SvgImportError::Svg(ref m) if m.contains("expands")), "{err:?}");
}

#[test]
fn a_use_fan_out_inside_a_foreign_namespace_is_not_counted() {
    let text = String::from_utf8(use_bomb(r##"href="#{t}""##)).expect("utf8");
    let (head, rest) = text.split_once("<g id=\"g0\">").expect("body");
    let wrapped = format!(r#"{head}<x:wrap xmlns:x="urn:other"><g id="g0">{}</x:wrap></svg>"#, rest.trim_end_matches("</svg>"));
    assert!(super::expand::check(&wrapped, 500_000).is_ok());
}

#[test]
fn a_modest_use_fan_out_still_imports() {
    let mut body = String::from(r#"<g id="g0"><rect width="1" height="1"/></g>"#);
    for level in 1..=3 {
        let uses = format!(r##"<use href="#g{}"/>"##, level - 1).repeat(10);
        body.push_str(&format!(r#"<g id="g{level}">{uses}</g>"#));
    }
    body.push_str(r##"<use href="#g3"/>"##);
    assert!(import(&svg(&body)).is_ok());
}

#[test]
fn without_a_worker_the_shallow_depth_limit_refuses_deep_nesting() {
    let deep = format!("{}<rect width=\"1\" height=\"1\"/>{}", r#"<g opacity="0.9">"#.repeat(40), "</g>".repeat(40));
    assert!(run(&svg(&deep), parse::SHALLOW).is_err());
    assert!(run(&svg(&deep), parse::DEEP).is_ok());
}

#[test]
fn placing_a_drawing_leaves_a_font_the_page_already_has_as_pchelv() {
    let mut font = Dict::new();
    font.set(b"Type".to_vec(), Object::name("Font"));
    font.set(b"Subtype".to_vec(), Object::name("Type1"));
    font.set(b"BaseFont".to_vec(), Object::name("Courier"));
    let mut fonts = Dict::new();
    fonts.set(b"PCHelv".to_vec(), Object::Dict(font.clone()));
    let mut res = Dict::new();
    res.set(b"Font".to_vec(), Object::Dict(fonts));
    let mut doc = page_with([0.0, 0.0, 300.0, 400.0], &[(b"Resources", Object::Dict(res))]);
    let imported = import(&svg("<rect width='200' height='100'/>")).unwrap();
    place_svg(&mut doc, 0, None, &imported).unwrap();
    let page = pdfcraft_model::pages(&doc).swap_remove(0);
    let res = doc.resolve(page.dict.get(b"Resources").unwrap()).as_dict().cloned().unwrap();
    let fonts = doc.resolve(res.get(b"Font").unwrap()).as_dict().cloned().unwrap();
    let kept = doc.resolve(fonts.get(b"PCHelv").unwrap()).as_dict().cloned().unwrap();
    assert_eq!(kept.name(b"BaseFont"), Some(&b"Courier"[..]));
    assert!(page_content(&doc).contains("/PCSvg Do"));
    let xo = doc.resolve(res.get(b"XObject").unwrap()).as_dict().cloned().unwrap();
    assert!(xo.get(b"PCSvg").is_some());
}

/// A `use` fan-out of twelve levels over a base group. `id_tab` puts a tab at the end of every
/// id, and `href_tab` at the end of every reference.
fn tabbed_fan_out(id_tab: bool, href_tab: bool) -> Vec<u8> {
    let (id_end, ref_end) = (if id_tab { "&#9;" } else { "" }, if href_tab { "&#9;" } else { "" });
    let mut body = format!(r#"<g id="g0{id_end}"><rect width="1" height="1"/></g>"#);
    for level in 1..=12 {
        let uses = format!(r##"<use href="#g{}{ref_end}"/>"##, level - 1).repeat(10);
        body.push_str(&format!(r#"<g id="g{level}{id_end}">{uses}</g>"#));
    }
    body.push_str(&format!(r##"<use href="#g12{ref_end}"/>"##));
    svg(&body)
}

#[test]
fn a_use_in_a_foreign_namespace_is_not_followed_as_usvg_ignores_it() {
    // The same fan-out as above, but every `use` is `x:use`: usvg never follows those, so the
    // drawing is small and must not be refused.
    let mut body = String::from(r#"<g id="g0"><rect width="1" height="1"/></g>"#);
    for level in 1..=12 {
        let uses = format!(r##"<x:use href="#g{}"/>"##, level - 1).repeat(10);
        body.push_str(&format!(r#"<g id="g{level}">{uses}</g>"#));
    }
    body.push_str(r##"<x:use href="#g12"/>"##);
    let doc = String::from_utf8(svg(&body)).expect("utf8").replacen("<svg ", r#"<svg xmlns:x="urn:other" "#, 1);
    let done = import(doc.as_bytes());
    assert!(done.is_ok(), "{:?}", done.err());
}

#[test]
fn a_tab_belongs_to_the_id_a_use_names_as_it_does_for_usvg() {
    // Ids and references both end in a tab: the fan-out is real and must be refused, though a
    // trimmed reference would name no element at all.
    let err = import(&tabbed_fan_out(true, true)).unwrap_err();
    assert!(matches!(err, SvgImportError::Svg(ref m) if m.contains("expands")), "{err:?}");
    // A tab on the references only names no element, so usvg draws nothing for those uses: the
    // drawing is small and must not be refused.
    let done = import(&tabbed_fan_out(false, true));
    assert!(done.is_ok(), "{:?}", done.err());
}

/// Ten levels of markers, each holding a twelve-vertex path whose `link(level)` names the next.
fn marker_chain(link: &dyn Fn(usize) -> String) -> String {
    let d = "M0 0L1 1L2 2L3 3L4 4L5 5L6 6L7 7L8 8L9 9L10 10L11 11";
    let mut body = format!(r#"<marker id="m0"><path d="{d}"/></marker>"#);
    for level in 1..=10 {
        body.push_str(&format!(r#"<marker id="m{level}"><path d="{d}" {}/></marker>"#, link(level - 1)));
    }
    body
}

fn refused_quickly(body: &str) {
    let started = std::time::Instant::now();
    let err = import(&svg(body)).unwrap_err();
    assert!(matches!(err, SvgImportError::Svg(ref m) if m.contains("expands")), "{err:?}");
    assert!(started.elapsed().as_secs() < 5, "{:?}", started.elapsed());
}

#[test]
fn a_chain_of_markers_drawn_at_every_vertex_is_refused_quickly() {
    let chain = marker_chain(&|k| format!(r##"marker-mid="url(#m{k})""##));
    refused_quickly(&format!(r##"{chain}<path d="M0 0L10 10L20 0" marker-mid="url(#m10)"/>"##));
}

#[test]
fn a_marker_chain_is_refused_however_the_reference_is_written() {
    let by_style = marker_chain(&|k| format!(r##"style="marker-mid:url(#m{k})""##));
    refused_quickly(&format!(r##"{by_style}<path d="M0 0L10 10L20 0" style="marker: url('#m10')"/>"##));
    let chain = marker_chain(&|k| format!(r##"marker-mid="url(#m{k})""##));
    refused_quickly(&format!(r##"{chain}<g marker-mid="url(#m10)"><path d="M0 0L10 10L20 0"/></g>"##));
    refused_quickly(&format!(r##"<style>path {{ marker-mid: url(#m10) }}</style>{chain}<path d="M0 0L10 10L20 0"/>"##));
}

/// Ten levels of masks, patterns or clip paths, each holding ten shapes that name the next.
fn shape_chain(tag: &str, link: &dyn Fn(usize) -> String) -> String {
    let mut body = format!(r#"<{tag} id="r0"><rect width="1" height="1"/></{tag}>"#);
    for level in 1..=10 {
        let shapes = format!(r#"<rect width="1" height="1" {}/>"#, link(level - 1)).repeat(10);
        body.push_str(&format!(r#"<{tag} id="r{level}" width="1" height="1" patternUnits="userSpaceOnUse">{shapes}</{tag}>"#));
    }
    body
}

#[test]
fn chains_of_masks_patterns_and_clip_paths_are_refused_quickly() {
    let masks = shape_chain("mask", &|k| format!(r##"mask="url(#r{k})""##));
    refused_quickly(&format!(r##"{masks}<rect width="9" height="9" mask="url(#r10)"/>"##));
    let patterns = shape_chain("pattern", &|k| format!(r##"fill="url(#r{k})""##));
    refused_quickly(&format!(r##"{patterns}<rect width="9" height="9" fill="url(#r10)"/>"##));
    let clips = shape_chain("clipPath", &|k| format!(r##"clip-path="url(#r{k})""##));
    refused_quickly(&format!(r##"{clips}<rect width="9" height="9" clip-path="url(#r10)"/>"##));
}

#[test]
fn a_filter_list_and_an_fe_image_cannot_hide_a_chain() {
    let filters = shape_chain("filter", &|k| format!(r##"filter="url(#r{k})""##));
    refused_quickly(&format!(r##"{filters}<rect width="9" height="9" filter="url(#r0) url(#r10)"/>"##));
    let mut body = String::from(r#"<filter id="f0"><feFlood/></filter><g id="g0"><rect width="1" height="1"/></g>"#);
    for level in 1..=10 {
        let shapes = format!(r##"<rect width="1" height="1" filter="url(#f{})"/>"##, level - 1).repeat(10);
        body.push_str(&format!(r##"<filter id="f{level}"><feImage href="#g{level}"/></filter><g id="g{level}">{shapes}</g>"##));
    }
    refused_quickly(&format!(r##"{body}<rect width="9" height="9" filter="url(#f10)"/>"##));
}

#[test]
fn a_comment_cannot_hide_a_reference() {
    let by_style = marker_chain(&|k| format!(r##"style="/**/marker-mid:url(#m{k})""##));
    refused_quickly(&format!(r##"{by_style}<path d="M0 0L10 10L20 0" style="/* a:b; */ marker-mid /* c */ : url(#m10)"/>"##));
    let chain = marker_chain(&|k| format!(r##"marker-mid="url(#m{k})""##));
    refused_quickly(&format!(r##"<style>/* x; */ path {{ /*;*/ marker-mid /**/: url(#m10) }}</style>{chain}<path d="M0 0L10 10L20 0"/>"##));
}

#[test]
fn a_stylesheet_with_hundreds_of_clip_classes_is_still_accepted() {
    let mut css = String::new();
    let mut defs = String::new();
    let mut shapes = String::new();
    for i in 0..300 {
        css.push_str(&format!(".c{i}{{clip-path:url(#p{i})}}"));
        defs.push_str(&format!(r#"<clipPath id="p{i}"><rect width="5" height="5"/><rect width="4" height="4"/></clipPath>"#));
        shapes.push_str(&format!(r#"<rect class="c{i}" width="9" height="9"/>"#).repeat(6));
    }
    assert!(import(&svg(&format!("<style>{css}</style>{defs}{shapes}"))).is_ok());
}

#[test]
fn a_drawing_with_a_few_markers_and_masks_is_still_accepted() {
    let body = r##"<marker id="a"><circle r="1"/></marker><mask id="m"><rect width="9" height="9" fill="#fff"/></mask>
        <path d="M0 0L10 10L20 0L30 10" marker-start="url(#a)" marker-mid="url(#a)" marker-end="url(#a)"/>
        <rect width="9" height="9" mask="url(#m)"/>"##;
    assert!(import(&svg(body)).is_ok());
}

#[test]
fn a_use_fan_out_of_a_target_full_of_comments_is_refused_by_the_expansion_scan() {
    let comments = "<!---->".repeat(20_000);
    let uses = r##"<use href="#t"/>"##.repeat(200);
    let text = format!(r#"{HEAD}<g id="t">{comments}</g>{uses}</svg>"#);
    let err = super::expand::check(&text, 500_000).unwrap_err();
    assert!(matches!(err, SvgImportError::Svg(ref m) if m.contains("expands")), "{err:?}");
}

#[test]
fn a_linear_gradient_whose_end_points_coincide_paints_the_last_stop() {
    let (doc, root, _) = added(
        r#"<defs><linearGradient id="g" x1="0.5" y1="0.5" x2="0.5" y2="0.5"><stop offset="0" stop-color="red"/><stop offset="1" stop-color="blue"/></linearGradient></defs><rect width="200" height="100" fill="url(#g)"/>"#,
    );
    let Some(Object::Dict(p)) = resource(&doc, root, b"Pattern").first().cloned() else { panic!("no pattern") };
    let sh = doc.resolve(p.get(b"Shading").expect("shading")).as_dict().cloned().expect("dict");
    let c: Vec<f64> = sh.get(b"Coords").and_then(Object::as_array).expect("coords").iter().filter_map(Object::as_f64).collect();
    assert!(c[0] != c[2] || c[1] != c[3], "an axis with a direction: {c:?}");
    let f = doc.resolve(sh.get(b"Function").expect("function")).as_dict().cloned().expect("dict");
    let mut colours: Vec<Vec<f64>> = Vec::new();
    let parts: Vec<Dict> = match f.get(b"Functions").and_then(Object::as_array) {
        Some(list) => list.iter().filter_map(|o| doc.resolve(o).as_dict().cloned()).collect(),
        None => vec![f],
    };
    for part in &parts {
        for key in [&b"C0"[..], b"C1"] {
            colours.extend(part.get(key).and_then(Object::as_array).map(|a| a.iter().filter_map(Object::as_f64).collect()));
        }
    }
    assert!(!colours.is_empty() && colours.iter().all(|c| c == &[0.0, 0.0, 1.0]), "only the last stop: {colours:?}");
}

#[test]
fn a_linear_gradient_with_huge_coincident_end_points_still_has_an_axis() {
    let (doc, root, _) = added(
        r#"<defs><linearGradient id="g" gradientUnits="userSpaceOnUse" x1="1e20" y1="1e20" x2="1e20" y2="1e20"><stop offset="0" stop-color="red"/><stop offset="1" stop-color="blue"/></linearGradient></defs><rect width="200" height="100" fill="url(#g)"/>"#,
    );
    let Some(Object::Dict(p)) = resource(&doc, root, b"Pattern").first().cloned() else { panic!("no pattern") };
    let sh = doc.resolve(p.get(b"Shading").expect("shading")).as_dict().cloned().expect("dict");
    let c: Vec<f64> = sh.get(b"Coords").and_then(Object::as_array).expect("coords").iter().filter_map(Object::as_f64).collect();
    assert_eq!(c, [0.0, 0.0, 1.0, 0.0]);
}

#[test]
fn a_selector_of_endless_sibling_combinators_is_refused_before_it_is_matched() {
    let css = format!("{}g#last{{fill:red}}", "g+".repeat(200_000));
    let body = format!(r#"<style>{css}</style>{}<g id="last"/>"#, "<g/>".repeat(200_000));
    let err = import(&svg(&body)).unwrap_err();
    assert!(matches!(err, SvgImportError::Svg(ref m) if m.contains("selector")), "{err:?}");
}
