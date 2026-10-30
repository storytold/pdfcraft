//! Arabic items too big for one Type 3 font. Shaped clusters and glyph outlines are injected here,
//! so these run without the craft-fonts Arabic face. Shaping itself is covered by the face tests in
//! `tests.rs`, which run where the face is built in.

use std::cell::Cell;

use super::*;

/// Regression fingerprint for the small-item fixture: drawing bytes, font map and document
/// objects, with generated streams decoded so Flate backend selection cannot change the hash.
// Re-pinned when the standard-14 metrics became exact (F1). The Latin run in the fingerprinted
// item is "Hi " in Helvetica 12pt: the old character-class guess called H 680, i 260 and space
// 260 (14.4pt), where the published metrics are 722, 222 and 278 (14.664pt). The Arabic clusters
// that follow therefore start 0.264pt further right, which is the whole point of F1 -- the glyphs
// now land where the font says they do. Nothing about the Arabic path changed.
const SMALL_ITEM_FINGERPRINT: u64 = 9_200_256_185_091_160_371;

/// A cluster that shows one character with the single glyph `id`, at `advance` em.
fn cluster(id: u32, advance: f64) -> ShapedCluster {
    ShapedCluster { script: ShapedScript::Arabic, glyphs: vec![(id, [0.0, 0.0])], advance, text: "ب".into() }
}

/// One run of `clusters` as a line of an item at `item()`'s size.
fn line(clusters: Vec<ShapedCluster>, rtl: bool) -> LaidLine {
    let text = clusters.iter().map(|c| c.text.as_str()).collect();
    let width = clusters.iter().map(|c| c.advance).sum::<f64>() * item().size;
    (text, rtl, 0, vec![Piece::Shaped(clusters)], width)
}

/// A glyph outline: a box on the baseline, `advance` em wide.
fn boxed(advance: f64) -> GlyphOutline {
    let contours = vec![vec![[0.0, 0.0], [advance, 0.0], [advance, 0.5], [0.0, 0.5]]];
    GlyphOutline { contours, width: advance, bbox: [0.0, 0.0, advance, 0.5] }
}

fn item() -> AddedText {
    AddedText { rect: [72.0, 600.0, 540.0, 700.0], ..AddedText::default() }
}

/// Every object of `doc`, serialised: equal snapshots mean the document did not change.
fn snapshot(doc: &Document) -> Vec<u8> {
    let mut bytes = Vec::new();
    for num in doc.object_numbers() {
        let obj = doc.get(ObjRef { num, generation: doc.generation(num) });
        pdfcraft_cos::serialize(&obj, &mut bytes);
        bytes.push(b'\n');
    }
    bytes
}

/// Serialize generated objects with decoded stream bytes so the golden does not depend on which
/// Flate backend Cargo's unified dependency features select for the test binary. Only the raw
/// bytes (and so `/Length`, which the writer takes from them) are normalised: `/Filter` and
/// `/DecodeParms` stay in the hash, so a change that stops compressing generated streams, or
/// switches filters, still fails the golden.
fn golden_snapshot(doc: &Document) -> Vec<u8> {
    let mut bytes = Vec::new();
    for num in doc.object_numbers() {
        let mut obj = (*doc.get(ObjRef { num, generation: doc.generation(num) })).clone();
        if let Object::Stream(ref mut stream) = obj {
            let decoded = stream.decoded_strict().expect("generated stream decodes");
            stream.raw = decoded.into();
        }
        pdfcraft_cos::serialize(&obj, &mut bytes);
        bytes.push(b'\n');
    }
    bytes
}

/// The fonts an item drew, in creation order, with their glyph counts.
fn fonts_of(doc: &Document, fonts: &Dict) -> Vec<(Vec<u8>, usize)> {
    fonts
        .iter()
        .map(|(name, font)| {
            let glyphs = match doc.dict(font).as_ref().and_then(|f| f.get(b"CharProcs")) {
                Some(Object::Dict(procs)) => procs.len(),
                _ => 0,
            };
            (name.clone(), glyphs)
        })
        .collect()
}

/// The font and code of every glyph the content stream shows, in drawing order.
fn glyphs_shown(out: &[u8]) -> Vec<(Vec<u8>, u8)> {
    let mut font = Vec::new();
    let mut shown = Vec::new();
    for op in pdfcraft_content::parse(out).ops {
        if op.is("Tf") {
            font = op.name(0).unwrap_or_default().to_vec();
        } else if op.is("Tj")
            && let Some(Object::String(s)) = op.operands.first()
        {
            shown.push((font.clone(), s.bytes.first().copied().unwrap_or_default()));
        }
    }
    shown
}

/// 64-bit FNV-1a: a stable fingerprint for the golden check.
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3))
}

#[test]
fn an_item_past_the_old_glyph_limit_gets_a_font_per_240_glyphs() {
    // Sixteen fonts of 240 glyphs was the most an item could use. This one needs 3,841 glyphs.
    let n = 16 * GLYPHS_PER_FONT + 1;
    let laid = vec![line((0..n).map(|i| cluster(i as u32 + 1, 0.5)).collect(), false)];
    let mut doc = Document::new_empty();
    let (mut fonts, mut out) = (Dict::new(), Vec::new());
    let drawn = draw_laid_shaped(&mut doc, &item(), &laid, &Dict::new(), &mut fonts, &mut out, |_, _| Ok(boxed(0.5)));
    assert!(drawn.is_ok(), "{drawn:?}");
    let made = fonts_of(&doc, &fonts);
    let mut expected = vec![GLYPHS_PER_FONT; 16];
    expected.push(1);
    assert_eq!(made.iter().map(|(_, glyphs)| *glyphs).collect::<Vec<_>>(), expected);
    let shown = glyphs_shown(&out);
    assert_eq!(shown.len(), n);
    for (k, (font, code)) in shown.iter().enumerate() {
        assert_eq!(font, &made[k / GLYPHS_PER_FONT].0, "glyph {k} is drawn from the wrong font");
        assert_eq!(usize::from(*code), k % GLYPHS_PER_FONT + 1, "glyph {k} has the wrong code");
    }
}

#[test]
fn an_outline_missing_from_a_later_font_leaves_the_document_unchanged() {
    // Two fonts' worth of glyphs; the glyph in the second font has no outline.
    let n = 2 * GLYPHS_PER_FONT;
    let laid = vec![line((0..n).map(|i| cluster(i as u32 + 1, 0.5)).collect(), false)];
    let mut doc = Document::new_empty();
    let before = snapshot(&doc);
    let missing = n as u32;
    let (mut fonts, mut out) = (Dict::new(), Vec::new());
    let drawn = draw_laid_shaped(&mut doc, &item(), &laid, &Dict::new(), &mut fonts, &mut out, |_, id| {
        if id == missing { Err(GlyphError::Missing) } else { Ok(boxed(0.5)) }
    });
    assert!(matches!(&drawn, Err(EditError::Invalid(msg)) if msg.contains("can't show")), "{drawn:?}");
    assert_eq!(snapshot(&doc), before);
    assert!(fonts.is_empty() && out.is_empty());
}

#[test]
fn an_item_below_the_old_limit_is_drawn_exactly_as_before() {
    // A left-to-right line with a Latin run, a space and a two-glyph cluster, then a right-to-left
    // line. Glyphs repeat across the two lines and share one font.
    let space = ShapedCluster { script: ShapedScript::Arabic, glyphs: vec![(6, [0.0, 0.0])], advance: 0.25, text: " ".into() };
    let ligature = ShapedCluster { script: ShapedScript::Arabic, glyphs: vec![(4, [0.0, 0.0]), (5, [-0.1, 0.2])], advance: 0.6, text: "لا".into() };
    let mixed: LaidLine =
        ("Hi ب".into(), false, 0, vec![Piece::Latin("Hi ".into()), Piece::Shaped(vec![cluster(1, 0.5), cluster(2, 0.5), space, ligature])], 4.0);
    let rtl = line(vec![cluster(2, 0.5), cluster(9, 0.75)], true);
    let laid = vec![mixed, rtl];
    let mut doc = Document::new_empty();
    let (mut fonts, mut out) = (Dict::new(), Vec::new());
    let drawn = draw_laid_shaped(&mut doc, &item(), &laid, &Dict::new(), &mut fonts, &mut out, |_, id| Ok(boxed(0.5 + f64::from(id) * 0.01)));
    assert!(drawn.is_ok(), "{drawn:?}");
    assert_eq!(fonts.len(), 1);
    // The injected outlines are fixed; only the descriptor's family comes from craft-fonts.
    // Check that metadata separately, then normalize those two fields to the original golden.
    // ActualText is new metadata: check each line's value and remove only its added wrappers
    // before hashing. Drawing bytes and font objects still match the original golden exactly.
    let family = pdfcraft_fonts::document_arabic_font().map_or("Arabic", |face| face.family);
    for (_, font) in fonts.iter() {
        let descriptor = doc.dict(font).unwrap().get(b"FontDescriptor").and_then(Object::as_ref).unwrap();
        let dict = doc.dict(&Object::Ref(descriptor)).unwrap();
        assert_eq!(dict.name(b"FontName"), Some(family.replace(' ', "").as_bytes()));
        assert_eq!(dict.get(b"FontFamily").and_then(Object::as_string).unwrap().bytes, family.as_bytes());
        doc.update_dict(descriptor, |d| {
            d.set(b"FontName".to_vec(), Object::name("Arabic"));
            d.set(b"FontFamily".to_vec(), Object::String(PdfString::literal(b"Arabic".to_vec())));
        })
        .unwrap();
    }
    let mut bytes = out.clone();
    for (line, ..) in &laid {
        let hex: String = line.encode_utf16().map(|u| format!("{u:04X}")).collect();
        let header = format!("/Span <</ActualText <FEFF{hex}>>> BDC\n").into_bytes();
        let start = bytes.windows(header.len()).position(|w| w == header).expect("each line has its logical text");
        bytes.drain(start..start + header.len());
        let end = bytes.windows(4).position(|w| w == b"EMC\n").expect("each ActualText span closes");
        bytes.drain(end..end + 4);
    }
    pdfcraft_cos::serialize(&Object::Dict(fonts.clone()), &mut bytes);
    bytes.extend(golden_snapshot(&doc));
    assert_eq!(fnv1a(&bytes), SMALL_ITEM_FINGERPRINT, "small-item output changed");
}

#[test]
fn long_text_with_few_distinct_glyphs_needs_one_font() {
    // 5,000 clusters that repeat three glyphs: one font, and one outline read per glyph.
    let clusters: Vec<ShapedCluster> = (0..5_000u32).map(|i| cluster(1 + i % 3, 0.5)).collect();
    let laid = vec![line(clusters, false)];
    let reads = Cell::new(0usize);
    let mut doc = Document::new_empty();
    let (mut fonts, mut out) = (Dict::new(), Vec::new());
    let drawn = draw_laid_shaped(&mut doc, &item(), &laid, &Dict::new(), &mut fonts, &mut out, |_, _| {
        reads.set(reads.get() + 1);
        Ok(boxed(0.5))
    });
    assert!(drawn.is_ok(), "{drawn:?}");
    assert_eq!(fonts_of(&doc, &fonts).iter().map(|(_, glyphs)| *glyphs).collect::<Vec<_>>(), [3]);
    assert_eq!(reads.get(), 3);
    assert_eq!(glyphs_shown(&out).len(), 5_000);
}

#[test]
fn distinct_clusters_past_the_old_limit_share_their_glyph_outlines() {
    // 3,841 different clusters (their advances differ) built from four glyphs: four outlines are read.
    let clusters: Vec<ShapedCluster> = (0..3_841u32)
        .map(|i| ShapedCluster {
            script: ShapedScript::Arabic,
            glyphs: vec![(1 + i % 4, [0.0, 0.0])],
            advance: 0.5 + f64::from(i) * 1e-6,
            text: "ب".into(),
        })
        .collect();
    let laid = vec![line(clusters, false)];
    let reads = Cell::new(0usize);
    let mut doc = Document::new_empty();
    let (mut fonts, mut out) = (Dict::new(), Vec::new());
    let drawn = draw_laid_shaped(&mut doc, &item(), &laid, &Dict::new(), &mut fonts, &mut out, |_, _| {
        reads.set(reads.get() + 1);
        Ok(boxed(0.5))
    });
    assert!(drawn.is_ok(), "{drawn:?}");
    assert_eq!(fonts.len(), 17);
    assert_eq!(reads.get(), 4);
    assert_eq!(glyphs_shown(&out).len(), 3_841);
}

#[test]
fn hostile_clusters_draw_empty_or_fail_without_changing_the_document() {
    // A cluster with no glyphs and no text draws nothing, but it is still one glyph of a font.
    let empty = ShapedCluster { script: ShapedScript::Arabic, glyphs: Vec::new(), advance: 0.0, text: String::new() };
    let laid = vec![line(vec![empty, cluster(1, 0.5)], false)];
    let mut doc = Document::new_empty();
    let (mut fonts, mut out) = (Dict::new(), Vec::new());
    let drawn = draw_laid_shaped(&mut doc, &item(), &laid, &Dict::new(), &mut fonts, &mut out, |_, _| Ok(boxed(0.5)));
    assert!(drawn.is_ok(), "{drawn:?}");
    assert_eq!(glyphs_shown(&out).len(), 2);
    // A glyph id the face doesn't have fails the item before anything is written.
    let before = snapshot(&doc);
    let laid = vec![line(vec![cluster(1, 0.5), cluster(u32::MAX, 0.5)], false)];
    let (mut fonts, mut out) = (Dict::new(), Vec::new());
    let drawn = draw_laid_shaped(&mut doc, &item(), &laid, &Dict::new(), &mut fonts, &mut out, |_, id| {
        if id == u32::MAX { Err(GlyphError::Missing) } else { Ok(boxed(0.5)) }
    });
    assert!(drawn.is_err());
    assert_eq!(snapshot(&doc), before);
    assert!(fonts.is_empty() && out.is_empty());
}

#[test]
fn a_font_name_the_page_already_uses_is_not_reused() {
    let laid = vec![line(vec![cluster(1, 0.5)], false)];
    let mut doc = Document::new_empty();
    let (mut fonts, mut out) = (Dict::new(), Vec::new());
    let drawn = draw_laid_shaped(&mut doc, &item(), &laid, &Dict::new(), &mut fonts, &mut out, |_, _| Ok(boxed(0.5)));
    assert!(drawn.is_ok(), "{drawn:?}");
    let first = fonts_of(&doc, &fonts)[0].0.clone();
    // The same item on a page whose resources already use that name.
    let mut taken = Dict::new();
    taken.set(first.clone(), Object::Null);
    let mut doc = Document::new_empty();
    let (mut fonts, mut out) = (Dict::new(), Vec::new());
    let drawn = draw_laid_shaped(&mut doc, &item(), &laid, &taken, &mut fonts, &mut out, |_, _| Ok(boxed(0.5)));
    assert!(drawn.is_ok(), "{drawn:?}");
    let second = fonts_of(&doc, &fonts)[0].0.clone();
    assert_ne!(second, first);
    assert!(second.starts_with(b"PCAr"), "{}", String::from_utf8_lossy(&second));
}

#[test]
fn latin_in_a_shaped_item_uses_the_collision_free_font_name() {
    let mut doc = Document::new_empty();
    let mut taken = Dict::new();
    taken.set(b"PCFHelvetica".to_vec(), Object::Null);
    let t = item();
    let resources = draw::draw(&mut doc, &Content::Text(t.clone()), [1.0, 0.0, 0.0, 1.0, 0.0, 0.0], &taken, false).unwrap().resources;
    let mut fonts = resources.get(b"Font").unwrap().as_dict().unwrap().clone();
    let laid = vec![("Hi ب".into(), false, 0, vec![Piece::Latin("Hi ".into()), Piece::Shaped(vec![cluster(1, 0.5)])], 20.0)];
    let mut out = Vec::new();
    draw_laid_shaped(&mut doc, &t, &laid, &taken, &mut fonts, &mut out, |_, _| Ok(boxed(0.5))).unwrap();
    let latin = glyphs_shown(&out).into_iter().find(|(_, code)| *code == b'H').unwrap().0;
    assert_eq!(latin, b"PCFHelvetica1");
    assert_eq!(fonts.get(&latin).unwrap().as_dict().unwrap().name(b"BaseFont"), Some(b"Helvetica".as_slice()));
}

/// The (x, width) of every underline rule `out` draws.
fn rules(out: &[u8]) -> Vec<(f64, f64)> {
    String::from_utf8_lossy(out)
        .lines()
        .filter_map(|l| l.strip_suffix(" re f"))
        .filter_map(|l| {
            let v: Vec<f64> = l.split(' ').filter_map(|x| x.parse().ok()).collect();
            (v.len() == 4).then_some((v[0], v[2]))
        })
        .collect()
}

fn underlined(laid: &[LaidLine], text: AddedText) -> Vec<(f64, f64)> {
    let mut doc = Document::new_empty();
    let (mut fonts, mut out) = (Dict::new(), Vec::new());
    draw_laid_shaped(&mut doc, &AddedText { underline: true, ..text }, laid, &Dict::new(), &mut fonts, &mut out, |_, _| Ok(boxed(0.5))).unwrap();
    rules(&out)
}

/// The rule under a shaped line runs from its first letter to its last: not under the spaces at
/// either end, and a line of spaces alone has none.
#[test]
fn the_underline_of_a_shaped_line_skips_the_spaces_at_its_ends() {
    let space = || ShapedCluster { script: ShapedScript::Arabic, glyphs: vec![(6, [0.0, 0.0])], advance: 0.25, text: " ".into() };
    let size = item().size;
    // Two letters of 0.5 em, a space between them, and spaces at both ends.
    let line_of = |clusters: Vec<ShapedCluster>| line(clusters, false);
    let padded = || line_of(vec![space(), cluster(1, 0.5), space(), cluster(2, 0.5), space(), space()]);
    let bare = line_of(vec![cluster(1, 0.5), space(), cluster(2, 0.5)]);
    let spaces = line_of(vec![space(), space()]);
    let r = underlined(&[padded(), bare, spaces, line_of(vec![])], item());
    assert_eq!(r.len(), 2, "a rule for each of the two lines with letters: {r:?}");
    let letters = (0.5 + 0.25 + 0.5) * size;
    assert!((r[0].0 - (72.0 + 0.25 * size)).abs() < 1e-6, "starts at the first letter, past the leading space: {r:?}");
    assert!((r[0].1 - letters).abs() < 1e-6, "ends at the last letter: {r:?}");
    assert!((r[1].0 - 72.0).abs() < 1e-6 && (r[1].1 - letters).abs() < 1e-6, "{r:?}");
    // The spacing after the last letter isn't underlined either.
    let spaced = underlined(&[padded()], AddedText { char_spacing: 1.0, ..item() });
    assert!((spaced[0].1 - (letters + 2.0)).abs() < 1e-6, "three characters between the letters' ends, each 1 pt apart: {spaced:?}");
}

/// A Latin run in a shaped line is trimmed the same way.
#[test]
fn the_underline_of_a_latin_run_in_a_shaped_line_skips_its_spaces() {
    let size = item().size;
    let mixed: LaidLine =
        ("  Hi  ب ".into(), false, 0, vec![Piece::Latin("  Hi  ".into()), Piece::Shaped(vec![cluster(1, 0.5)]), Piece::Latin(" ".into())], 9.0);
    let r = underlined(&[mixed], item());
    let lead = super::layout::latin_width(&item(), "  ");
    let hi_end = super::layout::latin_width(&item(), "  Hi  ") + 0.5 * size;
    assert_eq!(r.len(), 1);
    assert!((r[0].0 - (72.0 + lead)).abs() < 1e-6, "past the leading spaces: {r:?}");
    assert!((r[0].1 - (hi_end - lead)).abs() < 1e-6, "to the letter, and not under the space after it: {r:?}");
}

/// Shaped glyphs stepping left (a negative character spacing) are underlined from their leftmost
/// to their rightmost reach.
#[test]
fn the_underline_of_a_shaped_line_with_a_negative_spacing_covers_its_glyphs() {
    let size = item().size;
    let laid = [line(vec![cluster(1, 0.1), cluster(2, 0.1), cluster(3, 0.1)], false)];
    let r = underlined(&laid, AddedText { char_spacing: -3.0, ..item() });
    assert_eq!(r.len(), 1, "{r:?}");
    // The pen steps (0.1 em - 3) left from 72; each glyph is 0.1 em wide.
    let step = 3.0 - 0.1 * size;
    assert!((r[0].0 - (72.0 - 2.0 * step)).abs() < 1e-6 && (r[0].1 - (2.0 * step + 0.1 * size)).abs() < 1e-6, "{r:?}");
}
