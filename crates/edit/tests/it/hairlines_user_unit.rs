//! Fix hairlines scales each page's initial CTM, tiling patterns, and Type 3 glyph procedures
//! by the page's `/UserUnit`, so line widths are measured and rewritten in physical points.

use pdfcraft_content::parse;
use pdfcraft_cos::{Document, ObjRef, Object};
use pdfcraft_edit::{Hairlines, fix_hairlines};
use std::sync::Arc;

/// A document of `objects` (object `i + 1` is the `i`th: a dictionary, and stream data when
/// it is a stream); object 1 is the catalog.
fn pdf(objects: &[(&str, Option<&[u8]>)]) -> Document {
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offs = Vec::new();
    for (i, (dict, data)) in objects.iter().enumerate() {
        offs.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        match data {
            Some(data) => {
                out.extend_from_slice(format!("<< {dict} /Length {} >>\nstream\n", data.len()).as_bytes());
                out.extend_from_slice(data);
                out.extend_from_slice(b"\nendstream");
            }
            None => out.extend_from_slice(dict.as_bytes()),
        }
        out.extend_from_slice(b"\nendobj\n");
    }
    let x = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for o in offs {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{x}\n%%EOF\n", objects.len() + 1).as_bytes());
    Document::open(Arc::new(out)).unwrap()
}

/// A one-page document with extra page dictionary entries `page_attrs` drawing `content`.
fn one_page(page_attrs: &str, content: &[u8]) -> Document {
    let page = format!("<< /Type /Page /Parent 2 0 R {page_attrs} /Contents 4 0 R >>");
    pdf(&[
        ("<< /Type /Catalog /Pages 2 0 R >>", None),
        ("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800] >>", None),
        (page.as_str(), None),
        ("", Some(content)),
    ])
}

/// A stream's decoded bytes.
fn stream_bytes(doc: &Document, r: ObjRef) -> Vec<u8> {
    match &*doc.get(r) {
        Object::Stream(s) => s.decoded().unwrap(),
        _ => panic!("not a stream"),
    }
}

/// A stream's data, its tokens joined by single spaces.
fn flat(doc: &Document, r: ObjRef) -> String {
    String::from_utf8_lossy(&stream_bytes(doc, r)).split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Page `i`'s content (a single stream), decoded.
fn page_bytes(doc: &Document, i: usize) -> Vec<u8> {
    let page = pdfcraft_model::pages(doc).swap_remove(i);
    stream_bytes(doc, page.dict.get(b"Contents").and_then(Object::as_ref).unwrap())
}

/// Page `i`'s content (a single stream), flattened.
fn page_text(doc: &Document, i: usize) -> String {
    String::from_utf8_lossy(&page_bytes(doc, i)).split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The object page `i`'s resources draw as `name`.
fn xobject(doc: &Document, i: usize, name: &[u8]) -> ObjRef {
    let page = pdfcraft_model::pages(doc).swap_remove(i);
    let res = doc.resolve(page.dict.get(b"Resources").unwrap());
    let xo = doc.resolve(res.as_dict().unwrap().get(b"XObject").unwrap());
    xo.as_dict().unwrap().get(name).and_then(Object::as_ref).unwrap()
}

/// The tiling pattern object page `i`'s resources draw as `name`.
fn pattern(doc: &Document, i: usize, name: &[u8]) -> ObjRef {
    let page = pdfcraft_model::pages(doc).swap_remove(i);
    let res = doc.resolve(page.dict.get(b"Resources").unwrap());
    let pats = doc.resolve(res.as_dict().unwrap().get(b"Pattern").unwrap());
    pats.as_dict().unwrap().get(name).and_then(Object::as_ref).unwrap()
}

/// The tiling pattern object `name` inside the resources of Form XObject `form`.
fn form_pattern(doc: &Document, form: ObjRef, name: &[u8]) -> ObjRef {
    let Object::Stream(s) = &*doc.get(form) else { panic!("not a form stream") };
    let res = doc.resolve(s.dict.get(b"Resources").unwrap());
    let pats = doc.resolve(res.as_dict().unwrap().get(b"Pattern").unwrap());
    pats.as_dict().unwrap().get(name).and_then(Object::as_ref).unwrap()
}

/// The Type 3 glyph stream object for `glyph` in font `font_name` of page `i`'s resources.
fn type3_glyph(doc: &Document, i: usize, font_name: &[u8], glyph: &[u8]) -> ObjRef {
    let page = pdfcraft_model::pages(doc).swap_remove(i);
    let res = doc.resolve(page.dict.get(b"Resources").unwrap());
    let fonts = doc.resolve(res.as_dict().unwrap().get(b"Font").unwrap());
    let font = doc.resolve(fonts.as_dict().unwrap().get(font_name).unwrap());
    let procs = doc.resolve(font.as_dict().unwrap().get(b"CharProcs").unwrap());
    procs.as_dict().unwrap().get(glyph).and_then(Object::as_ref).unwrap()
}

#[test]
fn a_stroke_wide_enough_after_user_unit_is_left_alone() {
    // 0.05 user units under /UserUnit 10 is 0.5 pt on the page (above the 0.216 pt default).
    let mut doc = one_page("/UserUnit 10", b"0.05 w 0 0 m 10 0 l S");
    let fixed = fix_hairlines(&mut doc, &[0], &Hairlines::default()).unwrap();
    assert_eq!(fixed.lines, 0);
    assert_eq!(fixed.pages, 0);
    assert_eq!(page_text(&doc, 0), "0.05 w 0 0 m 10 0 l S");
}

#[test]
fn a_hairline_on_a_user_unit_page_is_widened_in_user_units() {
    // 0.01 user units under /UserUnit 10 is 0.1 pt (below 0.216 pt), and 0 w is always a
    // hairline; both become 0.72 / 10 = 0.072 user units (0.72 pt on the page).
    let mut doc = one_page("/UserUnit 10", b"0.01 w 0 0 m 10 0 l S 0 w 0 1 m 10 1 l S");
    let fixed = fix_hairlines(&mut doc, &[0], &Hairlines::default()).unwrap();
    assert_eq!(fixed.lines, 2);
    assert_eq!(fixed.pages, 1);
    assert_eq!(page_text(&doc, 0), "0.01 w 0.072 w 0 0 m 10 0 l S 0.01 w 0 w 0.072 w 0 1 m 10 1 l S 0 w");
    assert_eq!(fix_hairlines(&mut doc, &[0], &Hairlines::default()).unwrap().lines, 0, "second run changes nothing");
}

#[test]
fn an_indirect_user_unit_is_followed() {
    let mut doc = pdf(&[
        ("<< /Type /Catalog /Pages 2 0 R >>", None),
        ("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800] >>", None),
        ("<< /Type /Page /Parent 2 0 R /UserUnit 5 0 R /Contents 4 0 R >>", None),
        ("", Some(b"0.05 w 0 0 m 10 0 l S 0.01 w 0 1 m 10 1 l S")),
        ("10", None),
    ]);
    let fixed = fix_hairlines(&mut doc, &[0], &Hairlines::default()).unwrap();
    assert_eq!(fixed.lines, 1);
    assert_eq!(page_text(&doc, 0), "0.05 w 0 0 m 10 0 l S 0.01 w 0.072 w 0 1 m 10 1 l S 0.01 w");
}

#[test]
fn invalid_missing_or_inherited_user_unit_falls_back_to_one() {
    for attrs in ["", "/UserUnit 0", "/UserUnit -10", "/UserUnit 0.5", "/UserUnit /Ten"] {
        let mut doc = one_page(attrs, b"0.05 w 0 0 m 10 0 l S");
        let fixed = fix_hairlines(&mut doc, &[0], &Hairlines::default()).unwrap();
        assert_eq!(fixed.lines, 1, "{attrs}");
        assert_eq!(page_text(&doc, 0), "0.05 w 0.72 w 0 0 m 10 0 l S 0.05 w", "{attrs}");
    }
    // Non-finite /UserUnit falls back to 1.0.
    let mut nan_doc = one_page("", b"0.05 w 0 0 m 10 0 l S");
    let page_ref = pdfcraft_model::pages(&nan_doc)[0].obj;
    nan_doc.update_dict(page_ref, |d| d.set(b"UserUnit".to_vec(), Object::Real(f64::NAN))).unwrap();
    assert_eq!(fix_hairlines(&mut nan_doc, &[0], &Hairlines::default()).unwrap().lines, 1);
    assert_eq!(page_text(&nan_doc, 0), "0.05 w 0.72 w 0 0 m 10 0 l S 0.05 w");
    // /UserUnit on a parent /Pages node is not inherited (ISO 32000-1 Table 30).
    let mut inherited = pdf(&[
        ("<< /Type /Catalog /Pages 2 0 R >>", None),
        ("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800] /UserUnit 10 >>", None),
        ("<< /Type /Page /Parent 2 0 R /Contents 4 0 R >>", None),
        ("", Some(b"0.05 w 0 0 m 10 0 l S")),
    ]);
    assert_eq!(fix_hairlines(&mut inherited, &[0], &Hairlines::default()).unwrap().lines, 1);
    assert_eq!(page_text(&inherited, 0), "0.05 w 0.72 w 0 0 m 10 0 l S 0.05 w");
}

#[test]
fn a_large_user_unit_keeps_the_replacement_width_nonzero() {
    // Both MAX_USER_UNIT (75,000) and values above it clamp to 75,000; 0.72 / 75,000 must
    // serialize as a non-zero real rather than rounding down to 0 w.
    for attrs in ["/UserUnit 75000", "/UserUnit 100000"] {
        let mut doc = one_page(attrs, b"0 w 0 0 m 1 0 l S");
        let fixed = fix_hairlines(&mut doc, &[0], &Hairlines::default()).unwrap();
        assert_eq!(fixed.lines, 1, "{attrs}");
        let widths: Vec<f64> =
            parse(&page_bytes(&doc, 0)).ops.iter().filter(|op| op.op.as_slice() == b"w").filter_map(|op| op.nums::<1>().map(|[w]| w)).collect();
        assert_eq!(widths.len(), 3, "{attrs}: {widths:?}");
        assert_eq!(widths[0], 0.0, "{attrs}");
        assert!(widths[1] > 0.0, "{attrs}: replacement width must not round to zero: {widths:?}");
        assert!((widths[1] * 75_000.0 - 0.72).abs() < 1e-6, "{attrs}: rendered width should be 0.72 pt: {widths:?}");
        assert_eq!(widths[2], 0.0, "{attrs}");
        assert_eq!(fix_hairlines(&mut doc, &[0], &Hairlines::default()).unwrap().lines, 0, "{attrs}: second run changes nothing");
    }
}

#[test]
fn a_form_shared_across_user_units_is_fixed_for_each_page() {
    // Both pages share one resource dictionary and Form XObject drawing a 0.05 user-unit line:
    // on page 0 (/UserUnit 1) it is a 0.05 pt hairline and must be widened to 0.72 w; on page 1
    // (/UserUnit 10) it is 0.5 pt and must remain untouched.
    let mut doc = pdf(&[
        ("<< /Type /Catalog /Pages 2 0 R >>", None),
        ("<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 600 800] >>", None),
        ("<< /Type /Page /Parent 2 0 R /Contents 5 0 R /Resources 6 0 R >>", None),
        ("<< /Type /Page /Parent 2 0 R /UserUnit 10 /Contents 5 0 R /Resources 6 0 R >>", None),
        ("", Some(b"/Fm0 Do")),
        ("<< /XObject << /Fm0 7 0 R >> >>", None),
        ("/Type /XObject /Subtype /Form /BBox [0 0 100 100]", Some(b"0.05 w 0 0 m 1 0 l S")),
    ]);
    let fixed = fix_hairlines(&mut doc, &[0, 1], &Hairlines::default()).unwrap();
    assert_eq!(fixed.lines, 1);
    assert_eq!(fixed.pages, 1);
    let on_plain = xobject(&doc, 0, b"Fm0");
    let on_scaled = xobject(&doc, 1, b"Fm0");
    assert_ne!(on_plain, on_scaled);
    assert_eq!(flat(&doc, on_plain), "0.05 w 0.72 w 0 0 m 1 0 l S 0.05 w");
    assert_eq!(flat(&doc, on_scaled), "0.05 w 0 0 m 1 0 l S");
}

#[test]
fn a_tiling_pattern_follows_the_page_user_unit() {
    let mut doc = pdf(&[
        ("<< /Type /Catalog /Pages 2 0 R >>", None),
        ("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800] >>", None),
        ("<< /Type /Page /Parent 2 0 R /UserUnit 10 /Contents 4 0 R /Resources << /Pattern << /P0 5 0 R >> >> >>", None),
        ("", Some(b"/Pattern cs /P0 scn 0 0 10 10 re f")),
        (
            "/Type /Pattern /PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 9 9] /XStep 9 /YStep 9 /Resources << >>",
            Some(b"0.05 w 0 0 m 9 9 l S 0.01 w 0 1 m 9 1 l S"),
        ),
    ]);
    let fixed = fix_hairlines(&mut doc, &[0], &Hairlines { patterns: true, ..Hairlines::default() }).unwrap();
    assert_eq!(fixed.lines, 1);
    assert_eq!(flat(&doc, ObjRef { num: 5, generation: 0 }), "0.05 w 0 0 m 9 9 l S 0.01 w 0.072 w 0 1 m 9 1 l S 0.01 w");
}

#[test]
fn a_tiling_pattern_shared_across_user_units_is_fixed_for_each_page() {
    // Page 0 (/UserUnit 10) and page 1 (/UserUnit 1) share one resource dictionary and tiling
    // pattern with `0.05 w`: 0.5 pt on page 0 (must stay uninflated) and 0.05 pt on page 1
    // (must be thickened to 0.72 w), regardless of the order in which pages are fixed.
    let base = pdf(&[
        ("<< /Type /Catalog /Pages 2 0 R >>", None),
        ("<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 600 800] >>", None),
        ("<< /Type /Page /Parent 2 0 R /UserUnit 10 /Contents 5 0 R /Resources 6 0 R >>", None),
        ("<< /Type /Page /Parent 2 0 R /Contents 5 0 R /Resources 6 0 R >>", None),
        ("", Some(b"/Pattern cs /P0 scn 0 0 10 10 re f")),
        ("<< /Pattern << /P0 7 0 R >> >>", None),
        (
            "/Type /Pattern /PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 9 9] /XStep 9 /YStep 9 /Resources << >>",
            Some(b"0.05 w 0 0 m 9 9 l S"),
        ),
    ]);
    let h = Hairlines { patterns: true, ..Hairlines::default() };
    for order in [[0, 1], [1, 0]] {
        let mut doc = base.clone();
        let fixed = fix_hairlines(&mut doc, &order, &h).unwrap();
        assert_eq!((fixed.lines, fixed.pages, fixed.elsewhere), (1, 1, 0), "{order:?}");
        let on_scaled = pattern(&doc, 0, b"P0");
        let on_plain = pattern(&doc, 1, b"P0");
        assert_ne!(on_scaled, on_plain, "{order:?}: pages with different /UserUnit must not share a mutated pattern");
        assert_eq!(flat(&doc, on_scaled), "0.05 w 0 0 m 9 9 l S", "{order:?}: /UserUnit 10 stroke stays uninflated");
        assert_eq!(flat(&doc, on_plain), "0.05 w 0.72 w 0 0 m 9 9 l S 0.05 w", "{order:?}: /UserUnit 1 hairline is widened");
        assert_eq!(fix_hairlines(&mut doc, &order, &h).unwrap().lines, 0, "{order:?}: second run changes nothing");
    }
}

#[test]
fn a_tiling_pattern_shared_via_inherited_resources_or_form_is_isolated_per_user_unit() {
    let h = Hairlines { patterns: true, ..Hairlines::default() };
    // Inherited `/Resources` on `/Pages`, with an indirect `/Pattern` dictionary.
    let inherited = pdf(&[
        ("<< /Type /Catalog /Pages 2 0 R >>", None),
        ("<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 600 800] /Resources << /Pattern 6 0 R >> >>", None),
        ("<< /Type /Page /Parent 2 0 R /UserUnit 10 /Contents 5 0 R >>", None),
        ("<< /Type /Page /Parent 2 0 R /Contents 5 0 R >>", None),
        ("", Some(b"/Pattern cs /P0 scn 0 0 10 10 re f")),
        ("<< /P0 7 0 R >>", None),
        (
            "/Type /Pattern /PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 9 9] /XStep 9 /YStep 9 /Resources << >>",
            Some(b"0.05 w 0 0 m 9 9 l S"),
        ),
    ]);
    for order in [[0, 1], [1, 0]] {
        let mut doc = inherited.clone();
        let fixed = fix_hairlines(&mut doc, &order, &h).unwrap();
        assert_eq!((fixed.lines, fixed.pages, fixed.elsewhere), (1, 1, 0), "inherited {order:?}");
        assert_eq!(flat(&doc, pattern(&doc, 0, b"P0")), "0.05 w 0 0 m 9 9 l S", "inherited {order:?}");
        assert_eq!(flat(&doc, pattern(&doc, 1, b"P0")), "0.05 w 0.72 w 0 0 m 9 9 l S 0.05 w", "inherited {order:?}");
    }
    // Shared Form XObject whose `/Resources` references the tiling pattern.
    let via_form = pdf(&[
        ("<< /Type /Catalog /Pages 2 0 R >>", None),
        ("<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 600 800] >>", None),
        ("<< /Type /Page /Parent 2 0 R /UserUnit 10 /Contents 5 0 R /Resources 6 0 R >>", None),
        ("<< /Type /Page /Parent 2 0 R /Contents 5 0 R /Resources 6 0 R >>", None),
        ("", Some(b"/Fm0 Do")),
        ("<< /XObject << /Fm0 7 0 R >> >>", None),
        ("/Type /XObject /Subtype /Form /BBox [0 0 100 100] /Resources << /Pattern << /P0 8 0 R >> >>", Some(b"/Pattern cs /P0 scn 0 0 10 10 re f")),
        (
            "/Type /Pattern /PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 9 9] /XStep 9 /YStep 9 /Resources << >>",
            Some(b"0.05 w 0 0 m 9 9 l S"),
        ),
    ]);
    for order in [[0, 1], [1, 0]] {
        let mut doc = via_form.clone();
        let fixed = fix_hairlines(&mut doc, &order, &h).unwrap();
        assert_eq!((fixed.lines, fixed.pages, fixed.elsewhere), (1, 1, 0), "form {order:?}");
        let fm_scaled = xobject(&doc, 0, b"Fm0");
        let fm_plain = xobject(&doc, 1, b"Fm0");
        assert_ne!(fm_scaled, fm_plain, "form {order:?}: shared form must be detached for the differing /UserUnit");
        assert_eq!(flat(&doc, form_pattern(&doc, fm_scaled, b"P0")), "0.05 w 0 0 m 9 9 l S", "form {order:?}");
        assert_eq!(flat(&doc, form_pattern(&doc, fm_plain, b"P0")), "0.05 w 0.72 w 0 0 m 9 9 l S 0.05 w", "form {order:?}");
    }
}

#[test]
fn a_type3_glyph_follows_the_page_user_unit() {
    // With /FontMatrix [0.1 0 0 0.1 0 0], nominal 10 user-unit text has glyph-to-user scale 1.0,
    // so on a /UserUnit 10 page a 0.05-unit glyph stroke is 0.5 pt (not a hairline) and a
    // 0.01-unit stroke is 0.1 pt (widened to 0.72 / 10 = 0.072 w).
    let mut doc = pdf(&[
        ("<< /Type /Catalog /Pages 2 0 R >>", None),
        ("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800] >>", None),
        ("<< /Type /Page /Parent 2 0 R /UserUnit 10 /Contents 4 0 R /Resources << /Font << /F3 5 0 R >> >> >>", None),
        ("", Some(b"BT /F3 10 Tf (a) Tj ET")),
        (
            "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 10 10] /FontMatrix [0.1 0 0 0.1 0 0] /CharProcs << /a 6 0 R >> /Encoding << /Differences [97 /a] >> /FirstChar 97 /LastChar 97 /Widths [10] >>",
            None,
        ),
        ("", Some(b"0.05 w 0 0 m 1 1 l S 0.01 w 0 1 m 1 0 l S")),
    ]);
    let h = Hairlines { type3: true, ..Hairlines::default() };
    let fixed = fix_hairlines(&mut doc, &[0], &h).unwrap();
    assert_eq!((fixed.lines, fixed.pages), (1, 1));
    assert_eq!(flat(&doc, type3_glyph(&doc, 0, b"F3", b"a")), "0.05 w 0 0 m 1 1 l S 0.01 w 0.072 w 0 1 m 1 0 l S 0.01 w");
    assert_eq!(fix_hairlines(&mut doc, &[0], &h).unwrap().lines, 0, "second run changes nothing");
}

#[test]
fn a_type3_font_shared_across_user_units_is_fixed_for_each_page() {
    // Page 0 (/UserUnit 10) and page 1 (/UserUnit 1) share one Type 3 font whose glyph stroke
    // is 0.05 user units at nominal 10 user-unit size: 0.5 pt on page 0 (kept) and 0.05 pt on
    // page 1 (widened to 0.72 w), in either page order.
    let base = pdf(&[
        ("<< /Type /Catalog /Pages 2 0 R >>", None),
        ("<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 600 800] >>", None),
        ("<< /Type /Page /Parent 2 0 R /UserUnit 10 /Contents 5 0 R /Resources 6 0 R >>", None),
        ("<< /Type /Page /Parent 2 0 R /Contents 5 0 R /Resources 6 0 R >>", None),
        ("", Some(b"BT /F3 10 Tf (a) Tj ET")),
        ("<< /Font << /F3 7 0 R >> >>", None),
        (
            "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 10 10] /FontMatrix [0.1 0 0 0.1 0 0] /CharProcs << /a 8 0 R >> /Encoding << /Differences [97 /a] >> /FirstChar 97 /LastChar 97 /Widths [10] >>",
            None,
        ),
        ("", Some(b"0.05 w 0 0 m 1 1 l S")),
    ]);
    let h = Hairlines { type3: true, ..Hairlines::default() };
    for order in [[0, 1], [1, 0]] {
        let mut doc = base.clone();
        let fixed = fix_hairlines(&mut doc, &order, &h).unwrap();
        assert_eq!((fixed.lines, fixed.pages, fixed.elsewhere), (1, 1, 0), "{order:?}");
        let on_scaled = type3_glyph(&doc, 0, b"F3", b"a");
        let on_plain = type3_glyph(&doc, 1, b"F3", b"a");
        assert_ne!(on_scaled, on_plain, "{order:?}");
        assert_eq!(flat(&doc, on_scaled), "0.05 w 0 0 m 1 1 l S", "{order:?}");
        assert_eq!(flat(&doc, on_plain), "0.05 w 0.72 w 0 0 m 1 1 l S 0.05 w", "{order:?}");
        assert_eq!(fix_hairlines(&mut doc, &order, &h).unwrap().lines, 0, "{order:?}: second run changes nothing");
    }
}
