// Copyright (c) 2026 Ken Mantle (KenM76). MIT; fixtures are hand-built synthetic bytes and pictures.
use std::sync::Arc;

use craft_metafile::{Cap, ClipPath, Font, HAlign, Item, Join, LineStyle, Picture, Seg, Text, Tile, VAlign};

use super::*;

fn le(values: &[i32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

fn record(out: &mut Vec<u8>, kind: u32, fields: &[u8]) {
    out.extend_from_slice(&kind.to_le_bytes());
    out.extend_from_slice(&u32::try_from(8 + fields.len()).unwrap().to_le_bytes());
    out.extend_from_slice(fields);
}

/// An EMF with a 100 x 50 mm frame holding `body` records.
fn emf(body: &[u8]) -> Vec<u8> {
    let mut h = le(&[0, 0, 999, 499, 0, 0, 9_999, 4_999]);
    h.extend_from_slice(b" EMF");
    h.extend_from_slice(&0x0001_0000u32.to_le_bytes());
    let total = 108 + body.len() + 20;
    h.extend_from_slice(&u32::try_from(total).unwrap().to_le_bytes());
    h.extend_from_slice(&5u32.to_le_bytes());
    h.extend_from_slice(&[8, 0, 0, 0]);
    h.extend_from_slice(&[0; 12]);
    for v in [1000u32, 1000, 100, 100, 0, 0, 0, 100_000, 100_000] {
        h.extend_from_slice(&v.to_le_bytes());
    }
    let mut out = Vec::new();
    record(&mut out, 1, &h);
    out.extend_from_slice(body);
    record(&mut out, 0x0E, &le(&[0, 16, 20]));
    out
}

/// A red brush selected, then one rectangle.
fn filled_rectangle() -> Vec<u8> {
    let mut body = Vec::new();
    record(&mut body, 0x27, &le(&[1, 0, 0x0000_00FF, 0])); // CREATEBRUSHINDIRECT
    record(&mut body, 0x25, &le(&[1])); // SELECTOBJECT
    record(&mut body, 0x2B, &le(&[100, 100, 500, 300])); // RECTANGLE
    emf(&body)
}

fn rect(x0: f32, y0: f32, x1: f32, y1: f32) -> Vec<Seg> {
    vec![Seg::Move(x0, y0), Seg::Line(x1, y0), Seg::Line(x1, y1), Seg::Line(x0, y1), Seg::Close]
}

fn path(fill: Option<[u8; 4]>, stroke: Option<([u8; 4], f32)>) -> Item {
    Item::Path { segs: rect(10.0, 10.0, 60.0, 40.0), fill, stroke, line: LineStyle::default(), even_odd: false, region: None, clips: Vec::new() }
}

fn picture(items: Vec<Item>) -> Picture {
    Picture { width: 200.0, height: 100.0, items, ..Picture::default() }
}

fn import_items(items: Vec<Item>) -> (Document, ObjRef, ImportedEmf) {
    let imported = from_picture(&picture(items)).expect("picture imports");
    let mut doc = Document::new_empty();
    let root = imported.add_to(&mut doc);
    (doc, root, imported)
}

fn stream_of(doc: &Document, r: ObjRef) -> pdfcraft_cos::Stream {
    match &*doc.get(r) {
        Object::Stream(s) => s.clone(),
        other => panic!("not a stream: {other:?}"),
    }
}

fn content(doc: &Document, form: ObjRef) -> String {
    String::from_utf8_lossy(&stream_of(doc, form).decoded().expect("decodes")).into_owned()
}

fn sub_dict(doc: &Document, dict: &Dict, key: &[u8]) -> Dict {
    doc.resolve(dict.get(key).expect("key present")).as_dict().cloned().expect("a dictionary")
}

fn resources(doc: &Document, form: ObjRef, category: &[u8]) -> Vec<Object> {
    let res = sub_dict(doc, &stream_of(doc, form).dict, b"Resources");
    sub_dict(doc, &res, category).iter().map(|(_, v)| (*doc.resolve(v)).clone()).collect()
}

fn face(family: &str, weight: u16, italic: bool) -> Font {
    Font { family: family.into(), height: -10.0, weight, italic, ..Font::default() }
}

fn text(s: &str, font: Font, dx: Vec<f32>) -> Item {
    Item::Text(Box::new(Text {
        transform: [1.0, 0.0, 0.0, 1.0, 20.0, 30.0],
        text: s.into(),
        dx,
        font,
        color: [0, 0, 255, 255],
        background: None,
        h_align: HAlign::Left,
        v_align: VAlign::Baseline,
        clip: None,
        region: None,
        clips: Vec::new(),
    }))
}

#[test]
fn a_filled_rectangle_imports_at_its_frame_size_and_flips_into_pdf_space() {
    let imported = import(&filled_rectangle()).expect("imports");
    let (w, h) = imported.size_pt();
    assert!((w - 283.46).abs() < 1.0 && (h - 141.73).abs() < 1.0, "{w} x {h}");
    assert!(imported.notes().is_empty(), "{}", imported.notes().summary());
    let mut doc = Document::new_empty();
    let root = imported.add_to(&mut doc);
    let d = stream_of(&doc, root).dict;
    assert_eq!(d.name(b"Subtype"), Some(&b"Form"[..]));
    let matrix: Vec<f64> = d.get(b"Matrix").and_then(Object::as_array).expect("matrix").iter().filter_map(Object::as_f64).collect();
    assert_eq!(matrix[..4], [1.0, 0.0, 0.0, -1.0]);
    assert!((matrix[5] - h).abs() < 1e-9, "the flip is about the picture height");
    let c = content(&doc, root);
    assert!(c.contains("1 0 0 rg") && c.contains("\nB*\n"), "red fill and the default black pen: {c}");
}

#[test]
fn every_truncation_is_refused_not_panicked() {
    let bytes = filled_rectangle();
    for n in 0..bytes.len() {
        let _ = import(&bytes[..n]);
    }
    assert!(import(&bytes[..40]).is_err());
}

#[test]
fn a_file_cut_before_its_end_record_is_added_in_part_and_says_so() {
    let whole = filled_rectangle();
    assert!(import(&whole).expect("imports").notes().is_empty());
    // The 20-byte end-of-file record is the last record: without it the file stops after its shape.
    let cut = &whole[..whole.len() - 20];
    let imported = import(cut).expect("a cut file still imports what it holds");
    assert!(imported.notes().cut_short, "{:?}", imported.notes());
    assert!(imported.notes().summary().contains("cut short"), "{}", imported.notes().summary());
}

#[test]
fn bytes_that_are_not_a_metafile_or_are_too_big_are_refused() {
    assert!(matches!(import(b"%PDF-1.7 not a metafile at all"), Err(EmfImportError::Metafile(_))));
    assert!(matches!(import(&[]), Err(EmfImportError::Metafile(_))));
    assert_eq!(import(&vec![0u8; MAX_INPUT_BYTES + 1]).unwrap_err(), EmfImportError::TooLarge { limit: MAX_INPUT_BYTES });
}

#[test]
fn a_picture_without_a_usable_size_is_refused() {
    for (w, h) in [(0.0, 10.0), (10.0, -1.0), (f32::NAN, 10.0), (2.0e6, 10.0)] {
        let pic = Picture { width: w, height: h, ..Picture::default() };
        assert!(matches!(from_picture(&pic), Err(EmfImportError::BadSize(..))), "{w} x {h}");
    }
}

#[test]
fn a_stroke_carries_width_cap_join_miter_and_dashes() {
    let line = LineStyle { cap: Cap::Square, join: Join::Miter, miter_limit: 4.0, dash: vec![6.0, 2.0] };
    let item = Item::Path {
        segs: rect(10.0, 10.0, 60.0, 40.0),
        fill: None,
        stroke: Some(([0, 128, 0, 255], 3.0)),
        line,
        even_odd: false,
        region: None,
        clips: vec![],
    };
    let (doc, root, _) = import_items(vec![item]);
    let c = content(&doc, root);
    for want in ["0 0.50196 0 RG", "3 w", "2 J", "0 j", "4 M", "[6 2 ] 0 d", "\nS\n"] {
        assert!(c.contains(want), "{want} missing from {c}");
    }
    assert!(!c.contains("\nf\n"), "no fill: {c}");
}

#[test]
fn a_round_cap_and_join_and_a_bevel_are_written_as_their_pdf_codes() {
    let line = LineStyle { cap: Cap::Round, join: Join::Round, miter_limit: 10.0, dash: vec![] };
    let item = Item::Path {
        segs: rect(10.0, 10.0, 60.0, 40.0),
        fill: None,
        stroke: Some(([0, 0, 0, 255], 1.0)),
        line,
        even_odd: false,
        region: None,
        clips: vec![],
    };
    let (doc, root, _) = import_items(vec![item]);
    let c = content(&doc, root);
    assert!(c.contains("1 J") && c.contains("1 j"), "{c}");
    let line = LineStyle { cap: Cap::Flat, join: Join::Bevel, miter_limit: 10.0, dash: vec![] };
    let item = Item::Path {
        segs: rect(10.0, 10.0, 60.0, 40.0),
        fill: None,
        stroke: Some(([0, 0, 0, 255], 1.0)),
        line,
        even_odd: false,
        region: None,
        clips: vec![],
    };
    let (doc, root, _) = import_items(vec![item]);
    let c = content(&doc, root);
    assert!(c.contains("0 J") && c.contains("2 j"), "{c}");
}

#[test]
fn a_small_drawing_on_a_large_page_is_centred_at_its_own_size() {
    let mut doc = page_doc(1000.0, 1000.0, 0);
    let rect = place_emf(&mut doc, 0, None, &imported_rectangle()).unwrap();
    assert_eq!(rect, [400.0, 450.0, 600.0, 550.0]);
}

#[test]
fn a_hairline_pen_is_the_thinnest_line_and_unusable_dashes_are_left_out() {
    let line = LineStyle { dash: vec![0.0, 0.0], ..LineStyle::default() };
    let item = Item::Path {
        segs: rect(0.0, 0.0, 5.0, 5.0),
        fill: None,
        stroke: Some(([0, 0, 0, 255], 0.0)),
        line,
        even_odd: false,
        region: None,
        clips: vec![],
    };
    let (doc, root, _) = import_items(vec![item]);
    let c = content(&doc, root);
    assert!(c.contains("0 w") && !c.contains(" d\n"), "{c}");
}

#[test]
fn fill_and_stroke_of_one_alpha_paint_together_and_two_alphas_paint_apart() {
    let (doc, root, _) = import_items(vec![path(Some([255, 0, 0, 255]), Some(([0, 0, 255, 255], 2.0)))]);
    let c = content(&doc, root);
    assert!(c.contains("\nB\n") && !c.contains("gs"), "{c}");

    let (doc, root, _) = import_items(vec![path(Some([255, 0, 0, 128]), Some(([0, 0, 255, 255], 2.0)))]);
    let c = content(&doc, root);
    assert!(c.contains("\nf\n") && c.contains("\nS\n") && !c.contains("\nB\n"), "{c}");
    let gs = resources(&doc, root, b"ExtGState");
    assert_eq!(gs.len(), 1, "only the translucent fill needs a state");
    let alpha = gs[0].as_dict().and_then(|d| d.get(b"ca")).and_then(Object::as_f64).expect("ca");
    assert!((alpha - 128.0 / 255.0).abs() < 1e-3, "{alpha}");
    // The fill's state is closed before the opaque stroke starts, so the stroke is not translucent.
    let (gs_at, q_close, stroke) = (c.find(" gs").expect("gs"), c.find("\nf\nQ\n").expect("fill then Q"), c.find("\nS\n").expect("S"));
    assert!(gs_at < q_close && q_close < stroke, "{c}");
}

#[test]
fn a_fully_transparent_item_draws_nothing() {
    let (doc, root, _) = import_items(vec![path(Some([255, 0, 0, 0]), Some(([0, 0, 255, 0], 2.0)))]);
    assert!(content(&doc, root).trim().is_empty());
}

#[test]
fn an_even_odd_fill_uses_the_even_odd_operator() {
    let item = Item::Path {
        segs: rect(0.0, 0.0, 5.0, 5.0),
        fill: Some([1, 2, 3, 255]),
        stroke: None,
        line: LineStyle::default(),
        even_odd: true,
        region: None,
        clips: vec![],
    };
    let (doc, root, _) = import_items(vec![item]);
    assert!(content(&doc, root).contains("\nf*\n"));
}

#[test]
fn a_clip_region_and_clip_paths_limit_the_item_inside_a_saved_state() {
    let clip = Arc::new(ClipPath { segs: rect(0.0, 0.0, 30.0, 30.0), even_odd: true });
    let item = Item::Path {
        segs: rect(10.0, 10.0, 60.0, 40.0),
        fill: Some([9, 9, 9, 255]),
        stroke: None,
        line: LineStyle::default(),
        even_odd: false,
        region: Some(vec![[5.0, 5.0, 150.0, 90.0]]),
        clips: vec![clip],
    };
    let (doc, root, _) = import_items(vec![item]);
    let c = content(&doc, root);
    assert!(c.starts_with("q\n"), "{c}");
    assert!(c.trim_end().ends_with("Q"), "{c}");
    assert_eq!(c.matches("W\nn\n").count(), 1, "the region clips non-zero: {c}");
    assert_eq!(c.matches("W*\nn\n").count(), 1, "the clip path keeps its even-odd rule: {c}");
}

fn bitmap(width: u32, height: u32, rgba: Vec<u8>) -> Item {
    Item::Bitmap { rect: [10.0, 20.0, 40.0, 30.0], transform: [40.0, 0.0, 0.0, 30.0, 10.0, 20.0], width, height, rgba, region: None, clips: vec![] }
}

#[test]
fn an_opaque_bitmap_is_an_rgb_image_drawn_in_its_place() {
    let (doc, root, imported) = import_items(vec![bitmap(2, 1, vec![255, 0, 0, 255, 0, 255, 0, 255])]);
    assert!(imported.notes().is_empty());
    // The unit square runs y down for the bitmap and y up for an image: [a b -c -d c+e d+f].
    assert!(content(&doc, root).contains("40 0 0 -30 10 50 cm\n/X1 Do"), "{}", content(&doc, root));
    let Object::Stream(image) = &resources(&doc, root, b"XObject")[0] else { panic!("an image stream") };
    assert_eq!(image.dict.name(b"ColorSpace"), Some(&b"DeviceRGB"[..]));
    assert!(image.dict.get(b"SMask").is_none());
    assert_eq!(image.decoded().expect("decodes"), vec![255, 0, 0, 0, 255, 0]);
}

#[test]
fn a_bitmap_with_alpha_gets_a_soft_mask() {
    let (doc, root, _) = import_items(vec![bitmap(2, 1, vec![255, 0, 0, 255, 0, 255, 0, 40])]);
    let Object::Stream(image) = &resources(&doc, root, b"XObject")[0] else { panic!("an image stream") };
    let mask = doc.resolve(image.dict.get(b"SMask").expect("soft mask"));
    let Object::Stream(mask) = &*mask else { panic!("a mask stream") };
    assert_eq!(mask.dict.name(b"ColorSpace"), Some(&b"DeviceGray"[..]));
    assert_eq!(mask.decoded().expect("decodes"), vec![255, 40]);
}

#[test]
fn a_bitmap_whose_pixels_do_not_match_its_size_is_dropped_and_counted() {
    let (doc, root, imported) = import_items(vec![bitmap(4, 4, vec![0; 8])]);
    assert!(content(&doc, root).trim().is_empty());
    assert_eq!(imported.notes().dropped_items, 1);
    assert!(imported.notes().summary().contains("not carried"), "{}", imported.notes().summary());
}

fn pattern(tile: &Arc<Tile>) -> Item {
    Item::Pattern { segs: rect(10.0, 10.0, 90.0, 60.0), even_odd: false, tile: Arc::clone(tile), region: None, clips: vec![] }
}

#[test]
fn a_brush_tile_becomes_one_tiling_pattern_shared_by_the_items_that_use_it() {
    let tile = Arc::new(Tile {
        width: 2,
        height: 2,
        rgba: vec![0, 0, 0, 255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255],
        cell: [4.0, 4.0],
        origin: [0.0, 0.0],
        sampled: false,
    });
    let (doc, root, _) = import_items(vec![pattern(&tile), pattern(&tile)]);
    let c = content(&doc, root);
    assert_eq!(c.matches("/Pattern cs").count(), 2, "{c}");
    assert_eq!(c.matches("/P1 scn").count(), 2, "one pattern, used twice: {c}");
    let patterns = resources(&doc, root, b"Pattern");
    assert_eq!(patterns.len(), 1);
    let Object::Stream(p) = &patterns[0] else { panic!("a pattern stream") };
    assert_eq!(p.dict.get(b"PatternType").and_then(Object::as_f64), Some(1.0));
    assert_eq!(p.dict.get(b"XStep").and_then(Object::as_f64), Some(2.0));
    let m: Vec<f64> = p.dict.get(b"Matrix").and_then(Object::as_array).expect("matrix").iter().filter_map(Object::as_f64).collect();
    assert_eq!(m, vec![4.0, 0.0, 0.0, 4.0, 0.0, 0.0], "tile pixels to points");
}

#[test]
fn a_sampled_tile_is_placed_once_inside_its_path_and_not_tiled() {
    let tile =
        Arc::new(Tile { width: 2, height: 1, rgba: vec![255, 0, 0, 255, 0, 0, 255, 255], cell: [5.0, 5.0], origin: [10.0, 10.0], sampled: true });
    let (doc, root, _) = import_items(vec![pattern(&tile)]);
    let c = content(&doc, root);
    assert!(!c.contains("scn") && !c.contains("/Pattern cs"), "{c}");
    assert_eq!(c.matches(" Do").count(), 1, "{c}");
    assert!(c.contains("h\nW\nn\n"), "clipped to the path: {c}");
    let images = resources(&doc, root, b"XObject");
    assert_eq!(images.len(), 1);
    let Object::Stream(i) = &images[0] else { panic!("an image stream") };
    assert_eq!(i.dict.get(b"Interpolate"), Some(&Object::Bool(true)));
}

#[test]
fn a_sampled_tile_used_by_two_shapes_writes_its_image_once() {
    let tile =
        Arc::new(Tile { width: 2, height: 1, rgba: vec![255, 0, 0, 255, 0, 0, 255, 128], cell: [5.0, 5.0], origin: [10.0, 10.0], sampled: true });
    let (doc, root, _) = import_items(vec![pattern(&tile), pattern(&tile)]);
    let c = content(&doc, root);
    assert_eq!(c.matches(" Do").count(), 2, "both shapes still draw: {c}");
    assert_eq!(c.matches("h\nW\nn\n").count(), 2, "each inside its own path: {c}");
    assert_eq!(resources(&doc, root, b"XObject").len(), 1, "one image for the one tile");
}

#[test]
fn text_is_drawn_in_a_standard_14_face_chosen_from_the_font() {
    let items = vec![
        text("a", face("Arial", 400, false), vec![]),
        text("b", face("Times New Roman", 700, false), vec![]),
        text("c", face("Courier New", 400, true), vec![]),
        text("d", face("Verdana", 700, true), vec![]),
    ];
    let (doc, root, imported) = import_items(items);
    let mut bases: Vec<String> = resources(&doc, root, b"Font")
        .iter()
        .filter_map(|f| f.as_dict().and_then(|d| d.name(b"BaseFont")).map(|n| String::from_utf8_lossy(n).into_owned()))
        .collect();
    bases.sort();
    assert_eq!(bases, ["Courier-Oblique", "Helvetica", "Helvetica-BoldOblique", "Times-Bold"]);
    assert_eq!(imported.notes().fonts_substituted, 4);
    assert!(imported.notes().summary().contains("approximated: 4 text strings in a substituted font"));
    assert!(content(&doc, root).contains("<61> Tj"), "{}", content(&doc, root));
}

#[test]
fn text_keeps_the_files_advances_and_flips_glyphs_upright() {
    // Helvetica: 'A' is 667 and 'B' 667 thousandths; the file puts them 12 apart at 10 per em.
    let (doc, root, _) = import_items(vec![text("AB", face("Arial", 400, false), vec![12.0, 12.0])]);
    let c = content(&doc, root);
    assert!(c.contains("/F1 10 Tf\n1 0 0 -1 20 30 Tm"), "{c}");
    // natural 6.67 vs wanted 12: the next glyph moves right by 5.33 = 533 thousandths.
    assert!(c.contains("[<41>-533 <42>-533 ] TJ"), "{c}");
}

#[test]
fn characters_winansi_cannot_hold_are_replaced_and_counted() {
    let (doc, root, imported) = import_items(vec![text("a\u{4e2d}\u{20ac}\tb\u{1}", face("Arial", 400, false), vec![])]);
    // a, ?, euro (0x80), tab as space, b; the control character is dropped.
    assert!(content(&doc, root).contains("<613F802062> Tj"), "{}", content(&doc, root));
    assert_eq!(imported.notes().characters_replaced, 1);
}

#[test]
fn symbol_font_text_and_unusable_sizes_are_counted_not_drawn() {
    let symbol = Font { charset: craft_metafile::SYMBOL_CHARSET, ..face("Symbol", 400, false) };
    let broken = Font { height: f32::NAN, ..face("Arial", 400, false) };
    let (doc, root, imported) = import_items(vec![text("abc", symbol, vec![]), text("abc", broken, vec![])]);
    assert!(content(&doc, root).trim().is_empty());
    assert_eq!(imported.notes().text_skipped, 2);
}

#[test]
fn alignment_moves_the_start_by_the_advance_and_the_baseline_by_the_face_ascender() {
    let at = |h: HAlign, v: VAlign| {
        let mut item = text("AB", face("Arial", 400, false), vec![10.0, 10.0]);
        if let Item::Text(t) = &mut item {
            t.h_align = h;
            t.v_align = v;
        }
        let (doc, root, _) = import_items(vec![item]);
        let c = content(&doc, root);
        let tm = c.lines().find(|l| l.ends_with(" Tm")).expect("a Tm line").to_string();
        let n: Vec<f64> = tm.split_whitespace().filter_map(|t| t.parse().ok()).collect();
        (n[4], n[5])
    };
    assert_eq!(at(HAlign::Left, VAlign::Baseline), (20.0, 30.0));
    assert_eq!(at(HAlign::Center, VAlign::Baseline), (10.0, 30.0));
    assert_eq!(at(HAlign::Right, VAlign::Baseline), (0.0, 30.0));
    // Top of the cell: the baseline is the Windows cell ascent of Arial (0.905 em of 10) below the reference.
    assert_eq!(at(HAlign::Left, VAlign::Top), (20.0, 39.05));
    assert_eq!(at(HAlign::Left, VAlign::Bottom), (20.0, 27.88));
}

#[test]
fn a_positive_font_height_is_the_whole_character_cell() {
    let mut font = face("Arial", 400, false);
    font.height = 11.17; // Arial's cell is 0.905 + 0.212 = 1.117 em
    let (doc, root, _) = import_items(vec![text("A", font, vec![])]);
    assert!(content(&doc, root).contains("/F1 10 Tf"), "{}", content(&doc, root));
}

#[test]
fn century_gothic_is_sans_and_monotype_faces_are_not_typewriter() {
    for (family, base) in
        [("Century Gothic", "Helvetica"), ("Century Schoolbook", "Times-Roman"), ("Monotype Corsiva", "Helvetica"), ("Lucida Console", "Courier")]
    {
        let (doc, root, _) = import_items(vec![text("a", face(family, 400, false), vec![])]);
        let fonts = resources(&doc, root, b"Font");
        let got = fonts[0].as_dict().and_then(|d| d.name(b"BaseFont")).map(|n| String::from_utf8_lossy(n).into_owned());
        assert_eq!(got.as_deref(), Some(base), "{family}");
    }
}

#[test]
fn text_with_symbol_font_characters_is_skipped_whatever_the_charset() {
    let (doc, root, imported) = import_items(vec![text("\u{F061}\u{F062}", face("Wingdings", 400, false), vec![])]);
    assert!(content(&doc, root).trim().is_empty(), "{}", content(&doc, root));
    assert_eq!(imported.notes().text_skipped, 1);
}

#[test]
fn a_control_character_keeps_the_advance_the_file_gives_it() {
    let (doc, root, _) = import_items(vec![text("A\u{1}B", face("Arial", 400, false), vec![10.0, 10.0, 10.0])]);
    let c = content(&doc, root);
    assert!(c.contains("<41>") && c.contains("<20>") && c.contains("<42>"), "{c}");
}

#[test]
fn a_very_fine_logical_unit_keeps_its_text_scale() {
    let mut item = text("A", face("Arial", 400, false), vec![]);
    if let Item::Text(t) = &mut item {
        t.transform = [0.000004, 0.0, 0.0, 0.000004, 20.0, 30.0];
        t.font.height = -1000.0;
    }
    let (doc, root, _) = import_items(vec![item]);
    let c = content(&doc, root);
    let tm = c.lines().find(|l| l.ends_with(" Tm")).expect("a Tm line").to_string();
    let n: Vec<f64> = tm.split_whitespace().filter_map(|t| t.parse().ok()).collect();
    assert!((n[0] - 0.000004).abs() < 1e-9 && (n[3] + 0.000004).abs() < 1e-9, "{tm}");
}

#[test]
fn items_under_one_clip_write_it_once() {
    let clip = Arc::new(ClipPath { segs: rect(0.0, 0.0, 30.0, 30.0), even_odd: false });
    let shape = |clip: &Arc<ClipPath>| Item::Path {
        segs: rect(10.0, 10.0, 60.0, 40.0),
        fill: Some([9, 9, 9, 255]),
        stroke: None,
        line: LineStyle::default(),
        even_odd: false,
        region: None,
        clips: vec![Arc::clone(clip)],
    };
    let other = Arc::new(ClipPath { segs: rect(0.0, 0.0, 30.0, 30.0), even_odd: false });
    let items = vec![shape(&clip), shape(&clip), shape(&clip), shape(&other), path(Some([1, 2, 3, 255]), None)];
    let (doc, root, _) = import_items(items);
    let c = content(&doc, root);
    // Two distinct clip objects are written once each; the unclipped item closes the last.
    assert_eq!(c.matches("W\nn\n").count(), 2, "{c}");
    assert_eq!(c.matches("\nf\n").count(), 5, "{c}");
    assert_eq!(c.matches('q').count(), c.matches('Q').count(), "balanced: {c}");
}

#[test]
fn an_opaque_background_and_underline_are_drawn_behind_and_under_the_string() {
    let mut item = text("AB", face("Arial", 400, false), vec![10.0, 10.0]);
    if let Item::Text(t) = &mut item {
        t.background = Some([255, 255, 0, 255]);
        t.font.underline = true;
    }
    let (doc, root, _) = import_items(vec![item]);
    let c = content(&doc, root);
    assert!(c.contains("1 1 0 rg"), "background colour: {c}");
    assert_eq!(c.matches(" re\nf\n").count(), 2, "the cell box and the underline: {c}");
    assert!(c.find("1 1 0 rg") < c.find("BT"), "behind the text: {c}");
}

#[test]
fn reader_counters_reach_the_notes() {
    let pic = Picture {
        width: 10.0,
        height: 10.0,
        skipped_records: 3,
        truncated: true,
        dropped_images: 1,
        ignored_clips: 2,
        unplayed_raster_ops: 4,
        ..Picture::default()
    };
    let imported = from_picture(&pic).expect("imports");
    let n = imported.notes();
    assert_eq!((n.skipped_records, n.dropped_images, n.ignored_clips, n.unplayed_raster_ops), (3, 1, 2, 4));
    assert!(n.truncated && !n.is_empty());
    let s = n.summary();
    assert!(s.contains("3 unknown records") && s.contains("approximated: 4 raster operations"), "{s}");
}

#[test]
fn the_output_budget_refuses_past_its_limit() {
    let mut table = objects::ObjectTable::default();
    assert!(table.charge(MAX_CONTENT_BYTES).is_ok());
    assert_eq!(table.charge(1), Err(EmfImportError::TooComplex { limit: MAX_CONTENT_BYTES }));
}

#[test]
fn the_object_count_is_capped() {
    let mut table = objects::ObjectTable::default();
    for _ in 0..objects::MAX_OBJECTS {
        assert!(table.push(Object::Null).is_ok());
    }
    let err = table.push(Object::Null).unwrap_err();
    assert_eq!(err, EmfImportError::TooManyObjects { limit: objects::MAX_OBJECTS });
    let msg = err.to_string();
    assert!(msg.contains("200000 PDF objects") && !msg.contains("bytes"), "{msg}");
}

fn page_doc(w: f64, h: f64, rotate: i64) -> Document {
    let mut doc = Document::new_empty();
    let page = pdfcraft_organize::insert_blank_page(&mut doc, 0, w, h).unwrap();
    doc.update_dict(page, |d| d.set(b"Rotate".to_vec(), Object::Int(rotate))).unwrap();
    doc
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

fn imported_rectangle() -> ImportedEmf {
    from_picture(&picture(vec![path(Some([255, 0, 0, 255]), None)])).expect("imports")
}

#[test]
fn a_drawing_is_placed_on_a_page_in_the_box_asked_for() {
    let mut doc = page_doc(300.0, 400.0, 0);
    let rect = place_emf(&mut doc, 0, Some([10.0, 20.0, 110.0, 70.0]), &imported_rectangle()).unwrap();
    assert_eq!(rect, [10.0, 20.0, 110.0, 70.0]);
    assert!(page_content(&doc).contains("0.5 0 0 0.5 10 20 cm\n/PCEmf Do"), "{}", page_content(&doc));
    let page = pdfcraft_model::pages(&doc).swap_remove(0);
    let xo = sub_dict(&doc, &sub_dict(&doc, &page.dict, b"Resources"), b"XObject");
    assert!(xo.get(b"PCEmf").is_some());
}

#[test]
fn without_a_box_the_drawing_is_centred_and_shrunk_to_fit() {
    let mut doc = page_doc(100.0, 100.0, 0);
    let rect = place_emf(&mut doc, 0, None, &imported_rectangle()).unwrap();
    assert_eq!(rect, [10.0, 30.0, 90.0, 70.0]);
}

#[test]
fn a_turned_page_gets_the_drawing_upright_as_displayed() {
    let mut doc = page_doc(300.0, 400.0, 90);
    place_emf(&mut doc, 0, Some([0.0, 0.0, 200.0, 100.0]), &imported_rectangle()).unwrap();
    assert!(page_content(&doc).contains("0 1 -1 0"), "{}", page_content(&doc));
}

#[test]
fn a_second_drawing_on_a_page_gets_its_own_resource_name() {
    let mut doc = page_doc(300.0, 400.0, 0);
    place_emf(&mut doc, 0, None, &imported_rectangle()).unwrap();
    place_emf(&mut doc, 0, None, &imported_rectangle()).unwrap();
    let text = page_content(&doc);
    assert!(text.contains("/PCEmf Do") && text.contains("/PCEmf1 Do"), "{text}");
}

fn page_font(doc: &Document, name: &[u8]) -> Option<Object> {
    let pages = pdfcraft_model::pages(doc);
    let res = doc.resolve(pages[0].dict.get(b"Resources")?).as_dict()?.clone();
    doc.resolve(res.get(b"Font")?).as_dict()?.get(name).cloned()
}

#[test]
fn placing_a_drawing_keeps_the_pages_own_font_of_the_stamps_name_and_adds_none() {
    let mut doc = page_doc(300.0, 400.0, 0);
    place_emf(&mut doc, 0, None, &imported_rectangle()).unwrap();
    assert_eq!(page_font(&doc, b"PCHelv"), None, "no unused Helvetica is registered");

    let mut custom = Dict::new();
    custom.set(b"Type".to_vec(), Object::name("Font"));
    custom.set(b"Subtype".to_vec(), Object::name("Type1"));
    custom.set(b"BaseFont".to_vec(), Object::name("Times-Roman"));
    let (page, mut res) = {
        let pages = pdfcraft_model::pages(&doc);
        (pages[0].obj, pages[0].dict.get(b"Resources").map(|r| doc.resolve(r)).and_then(|r| r.as_dict().cloned()).unwrap_or_default())
    };
    let mut fonts = Dict::new();
    fonts.set(b"PCHelv".to_vec(), Object::Dict(custom.clone()));
    res.set(b"Font".to_vec(), Object::Dict(fonts));
    doc.update_dict(page, |d| d.set(b"Resources".to_vec(), Object::Dict(res))).unwrap();

    place_emf(&mut doc, 0, None, &imported_rectangle()).unwrap();
    assert_eq!(page_font(&doc, b"PCHelv"), Some(Object::Dict(custom)), "the page's own /PCHelv is untouched");
}

#[test]
fn an_empty_box_or_a_missing_page_is_refused_and_changes_nothing() {
    let mut doc = page_doc(300.0, 400.0, 0);
    let emf = imported_rectangle();
    assert!(place_emf(&mut doc, 0, Some([5.0, 5.0, 5.0, 50.0]), &emf).is_err());
    assert!(place_emf(&mut doc, 0, Some([0.0, 0.0, f64::NAN, 50.0]), &emf).is_err());
    assert!(place_emf(&mut doc, 3, None, &emf).is_err());
    assert_eq!(page_content(&doc), "");
}
