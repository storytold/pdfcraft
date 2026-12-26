//! Text drawn in the group of an ExtGState's soft mask shows through what the mask lets paint, so
//! a mark over it reaches it (#7884).

use super::*;

/// Over "SMASKSECRET" at (10, 100), 10 pt: 11 glyphs, 5 pt each.
const MARK: [f64; 4] = [5.0, 95.0, 70.0, 110.0];

/// A page that paints through a soft mask whose luminosity group (object 7) shows the text.
fn masked_page() -> Document {
    let group = stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 300 300] /Group << /S /Transparency /CS /DeviceGray >> /Resources << /Font << /F1 5 0 R >> >>",
        b"1 g BT /F1 10 Tf 10 100 Td (SMASKSECRET) Tj ET",
    );
    one_page(b"q /GS0 gs 0 0 0.6 rg 0 0 300 300 re f Q", "/ExtGState << /GS0 << /SMask << /S /Luminosity /G 7 0 R >> >> >>", vec![group])
}

#[test]
fn verification_counts_text_in_a_soft_mask_group_under_a_mark() {
    let mut doc = masked_page();
    assert_eq!(under(&mut doc, 0, &[MARK]), 11);
    assert_eq!(under(&mut doc, 0, &[[200.0, 200.0, 250.0, 250.0]]), 0, "a mark elsewhere meets none of it");
}

#[test]
fn applying_removes_text_in_a_soft_mask_group_and_keeps_the_mask() {
    let mut doc = masked_page();
    mark(&mut doc, 0, &[MARK], "");
    let r = apply(&mut doc, None).unwrap();
    assert_eq!((r.glyphs, r.forms_rewritten), (11, 1), "{r:?}");

    let bytes = write_full(&doc, &SaveOptions::default()).unwrap();
    assert!(!bytes.windows(11).any(|w| w == b"SMASKSECRET"), "the group's text survived the save");

    // The page still paints through a soft mask, now with the cleaned group.
    let saved = Document::open(Arc::new(bytes)).unwrap();
    let page = pdfcraft_model::pages(&saved).swap_remove(0);
    let res = saved.resolve(page.dict.get(b"Resources").unwrap()).as_dict().cloned().unwrap();
    let states = saved.resolve(res.get(b"ExtGState").unwrap()).as_dict().cloned().unwrap();
    assert!(!states.contains(b"GS0"), "the original state, which names the original group, is gone: {states:?}");
    let (name, state) = states.iter().next().expect("the copy is listed");
    let c = content(&saved, 0);
    assert!(c.contains(&format!("/{} gs", String::from_utf8_lossy(name))), "{c}");
    let mask = saved.resolve(saved.resolve(state).as_dict().unwrap().get(b"SMask").unwrap()).as_dict().cloned().unwrap();
    let Object::Stream(group) = &*saved.get(mask.get(b"G").and_then(Object::as_ref).unwrap()) else { panic!("the group is a stream") };
    let text = String::from_utf8_lossy(&group.decoded().unwrap()).into_owned();
    assert!(text.contains("BT") && !text.contains("SMASK"), "{text}");
}

#[test]
fn verification_counts_an_unreadable_soft_mask_group_under_a_mark() {
    // A group whose stream does not decode: apply refuses the page, so verification must not
    // report it clean.
    let group = stream("/Type /XObject /Subtype /Form /BBox [0 0 150 150] /Filter /FlateDecode", b"not deflate data SMASKSECRET");
    let mut doc =
        one_page(b"q /GS0 gs 0 0 0.6 rg 0 0 300 300 re f Q", "/ExtGState << /GS0 << /SMask << /S /Luminosity /G 7 0 R >> >> >>", vec![group]);
    assert!(under(&mut doc, 0, &[MARK]) > 0, "an unreadable group under a mark counts as what may remain");
    assert_eq!(under(&mut doc, 0, &[[200.0, 200.0, 250.0, 250.0]]), 0, "a group no mark meets is not counted");
    mark(&mut doc, 0, &[MARK], "");
    assert!(apply(&mut doc, None).is_err(), "apply refuses the page");
}

/// What the group of [`nested_unreadable`] draws, by object 8, where the mark meets it.
#[derive(Clone, Copy, Debug)]
enum Unreadable {
    /// A form whose stream does not decode.
    Undecodable,
    /// A form that draws itself, until the walk is too deep to go on.
    TooDeep,
    /// An XObject without a `/Subtype`, which is never read.
    NoSubtype,
}

/// A stroke far from the mark paints through a luminosity mask (`/BC [0]`) whose readable group
/// (object 7) draws, as `/Fm0`, an XObject (object 8) the walk can't read, over [0 0 150 150].
/// The group's white fill, which lets the stroke show, stays clear of the mark: one under it would
/// refuse the page on its own.
fn nested_unreadable(kind: Unreadable) -> Document {
    let group = stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 300 300] /Group << /S /Transparency /CS /DeviceGray >> /Resources << /XObject << /Fm0 8 0 R >> >>",
        b"1 g 150 150 150 150 re f /Fm0 Do",
    );
    let nested = match kind {
        Unreadable::Undecodable => stream("/Type /XObject /Subtype /Form /BBox [0 0 150 150] /Filter /FlateDecode", b"not deflate data"),
        Unreadable::TooDeep => {
            stream("/Type /XObject /Subtype /Form /BBox [0 0 150 150] /Resources << /XObject << /Fm0 8 0 R >> >>", b"0 g 0 0 150 150 re f /Fm0 Do")
        }
        Unreadable::NoSubtype => stream("/Type /XObject /BBox [0 0 150 150]", b"0 g 0 0 150 150 re f"),
    };
    one_page(
        b"q /GS1 gs 0 0 0 RG 2 w 200 200 m 280 280 l S Q",
        "/ExtGState << /GS1 << /SMask << /S /Luminosity /BC [0] /G 7 0 R >> >> >>",
        vec![group, nested],
    )
}

#[test]
fn verification_counts_an_unreadable_form_in_a_soft_mask_group_under_a_mark() {
    for kind in [Unreadable::Undecodable, Unreadable::TooDeep] {
        let mut doc = nested_unreadable(kind);
        assert!(under(&mut doc, 0, &[MARK]) > 0, "{kind:?}: a form in the group that apply can't read counts as what may remain");
        assert_eq!(under(&mut doc, 0, &[[200.0, 200.0, 250.0, 250.0]]), 0, "{kind:?}: a mark the form doesn't reach counts none of it");
    }
}

#[test]
fn an_unreadable_form_in_a_soft_mask_group_under_a_mark_refuses_the_page() {
    // Dropping it would change what the mask lets paint outside the mark, the stroke included.
    for kind in [Unreadable::Undecodable, Unreadable::TooDeep, Unreadable::NoSubtype] {
        let mut doc = nested_unreadable(kind);
        mark(&mut doc, 0, &[MARK], "");
        assert!(apply(&mut doc, None).is_err(), "{kind:?}: the form went unread, and with it what the mask lets paint outside the mark");
    }
}

#[test]
fn an_image_in_a_soft_mask_group_that_cant_be_cleared_refuses_the_page() {
    // A stroke far from the mark paints through a luminosity mask whose group (object 7) draws one
    // page-sized image (object 8) with a soft mask of its own (object 9), which can't be cleared.
    // Dropping the image would leave the black backdrop and hide the stroke everywhere.
    let group = stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 300 300] /Group << /S /Transparency /CS /DeviceGray >> /Resources << /XObject << /Im0 8 0 R >> >>",
        b"q 300 0 0 300 0 0 cm /Im0 Do Q",
    );
    let image = stream("/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 /SMask 9 0 R", b"\xff");
    let alpha = stream("/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8", b"\xff");
    let mut doc = one_page(
        b"q /GS1 gs 0 0 0 RG 2 w 200 200 m 280 280 l S Q",
        "/ExtGState << /GS1 << /SMask << /S /Luminosity /BC [0] /G 7 0 R >> >> >>",
        vec![group, image, alpha],
    );
    mark(&mut doc, 0, &[MARK], "");
    assert!(apply(&mut doc, None).is_err(), "the image went, and with it what the mask lets paint outside the mark");
}

#[test]
fn an_inline_image_in_a_soft_mask_group_under_a_mark_refuses_the_page() {
    // As above, with the group drawing its page-sized image inline, which is never cleared.
    let group = stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 300 300] /Group << /S /Transparency /CS /DeviceGray >>",
        b"q 300 0 0 300 0 0 cm BI /W 1 /H 1 /CS /G /BPC 8 ID \xff EI Q",
    );
    let mut doc = one_page(
        b"q /GS1 gs 0 0 0 RG 2 w 200 200 m 280 280 l S Q",
        "/ExtGState << /GS1 << /SMask << /S /Luminosity /BC [0] /G 7 0 R >> >> >>",
        vec![group],
    );
    mark(&mut doc, 0, &[MARK], "");
    assert!(apply(&mut doc, None).is_err(), "the image went, and with it what the mask lets paint outside the mark");
}

/// The samples of the image in [`reaching_mask_image`]'s group.
const PIXELS: &[u8; 16] = b"MASK-SECRET-PIXL";

/// A page that paints through a luminosity mask whose group, with the box `bbox`, draws an image
/// that can't be cleared, from (-50, -50) to (350, 350): past every edge of the 300 pt page. The
/// image is drawn inline, or as an XObject (object 8) with a soft mask of its own (object 9).
fn reaching_mask_image(bbox: &str, inline: bool) -> Document {
    let draw: &[u8] = if inline { b"BI /W 16 /H 1 /CS /G /BPC 8 ID MASK-SECRET-PIXL EI Q" } else { b"/Im0 Do Q" };
    let group = stream(
        &format!(
            "/Type /XObject /Subtype /Form /BBox {bbox} /Group << /S /Transparency /CS /DeviceGray >> /Resources << /XObject << /Im0 8 0 R >> >>"
        ),
        [b"q 400 0 0 400 -50 -50 cm ".as_slice(), draw].concat(),
    );
    let image = stream("/Type /XObject /Subtype /Image /Width 16 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 /SMask 9 0 R", PIXELS);
    let alpha = stream("/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8", b"\xff");
    one_page(
        b"q /GS1 gs 0 0 0 RG 2 w 200 200 m 280 280 l S Q",
        "/ExtGState << /GS1 << /SMask << /S /Luminosity /BC [0] /G 7 0 R >> >> >>",
        vec![group, image, alpha],
    )
}

#[test]
fn a_soft_mask_group_image_under_a_mark_wherever_it_can_show_goes() {
    // Only what lies off the page, or outside the group's box, escapes the mark: the mask is the
    // same there with the image or without it.
    for inline in [false, true] {
        for (bbox, rect) in [("[-100 -100 400 400]", [0.0, 0.0, 300.0, 300.0]), ("[0 0 300 250]", [0.0, 0.0, 300.0, 250.0])] {
            let mut doc = reaching_mask_image(bbox, inline);
            mark(&mut doc, 0, &[rect], "");
            let r = apply(&mut doc, None).unwrap_or_else(|e| panic!("inline {inline}, box {bbox}: {e}"));
            assert!(r.images_removed > 0, "inline {inline}, box {bbox}: {r:?}");
            let bytes = write_full(&doc, &SaveOptions { object_streams: false, ..SaveOptions::default() }).unwrap();
            assert!(!bytes.windows(PIXELS.len()).any(|w| w == PIXELS), "inline {inline}, box {bbox}: the image's samples stay in the saved file");
        }
    }
}

#[test]
fn a_soft_mask_group_image_past_a_mark_on_the_page_still_refuses_it() {
    // The image also reaches off the page, but it shows above the mark too, inside the group's box.
    for inline in [false, true] {
        let mut doc = reaching_mask_image("[-100 -100 400 400]", inline);
        mark(&mut doc, 0, &[[-100.0, -100.0, 400.0, 250.0]], "");
        assert!(apply(&mut doc, None).is_err(), "inline {inline}: the image went, and with it what the mask lets paint above the mark");
    }
}

#[test]
fn a_soft_mask_group_without_resources_does_not_keep_the_original_through_the_copied_ones() {
    // The group draws with the page's resources, which list the state naming the original group,
    // and an image the group does not draw, so the rewritten group gets a pruned copy of them.
    let group = stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 300 300] /Group << /S /Transparency /CS /DeviceGray >>",
        b"1 g BT /F1 10 Tf 10 100 Td (SMASKSECRET) Tj ET",
    );
    let image = stream("/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8", b"\x00");
    let mut doc = one_page(
        b"q /GS0 gs 0 0 0.6 rg 0 0 300 300 re f Q q 10 0 0 10 250 250 cm /Im0 Do Q",
        "/ExtGState << /GS0 << /SMask << /S /Luminosity /G 7 0 R >> >> >> /XObject << /Im0 8 0 R >>",
        vec![group, image],
    );
    mark(&mut doc, 0, &[MARK], "");
    let r = apply(&mut doc, None).unwrap();
    assert_eq!(r.glyphs, 11, "{r:?}");
    let bytes = write_full(&doc, &SaveOptions::default()).unwrap();
    assert!(!bytes.windows(11).any(|w| w == b"SMASKSECRET"), "the original group survived through the rewritten group's resources");
}

/// `masked_page` and a second page, both inheriting the font and the soft-mask state from the
/// page tree; the second page paints through the mask too when `again`.
fn two_pages_inheriting_the_mask(again: bool) -> Document {
    two_pages_sharing_the_mask(if again { b"q /GS0 gs 0 0 0.6 rg 0 0 300 300 re f Q" } else { b"0 0 0.6 rg 0 0 10 10 re f" })
}

/// `masked_page` and a second page drawing `second`, both inheriting from the page tree the font,
/// the soft-mask state /GS0, and /GS1, which sets no soft mask (`/None`).
fn two_pages_sharing_the_mask(second: &[u8]) -> Document {
    pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R 8 0 R] /Count 2 /Resources << /Font << /F1 5 0 R >> /ExtGState << /GS0 << /SMask << /S /Luminosity /G 7 0 R >> >> /GS1 << /SMask /None >> >> >> >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R >>".to_vec(),
        stream("", b"q /GS0 gs 0 0 0.6 rg 0 0 300 300 re f Q"),
        FONT.replace("95 0 R", "6 0 R").into_bytes(),
        widths(),
        stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 300 300] /Group << /S /Transparency /CS /DeviceGray >> /Resources << /Font << /F1 5 0 R >> >>",
            b"1 g BT /F1 10 Tf 10 100 Td (SMASKSECRET) Tj ET",
        ),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 9 0 R >>".to_vec(),
        stream("", second),
    ])
}

#[test]
fn an_inherited_soft_mask_state_does_not_keep_the_original_group() {
    let mut doc = two_pages_inheriting_the_mask(false);
    mark(&mut doc, 0, &[MARK], "");
    let r = apply(&mut doc, None).unwrap();
    assert_eq!(r.glyphs, 11, "{r:?}");
    let bytes = write_full(&doc, &SaveOptions::default()).unwrap();
    assert!(!bytes.windows(11).any(|w| w == b"SMASKSECRET"), "the original group survived through the shared resources");

    // A page that still paints through the original keeps it: nothing of it lies under a mark there.
    let mut doc = two_pages_inheriting_the_mask(true);
    mark(&mut doc, 0, &[MARK], "");
    apply(&mut doc, None).unwrap();
    let bytes = write_full(&doc, &SaveOptions::default()).unwrap();
    assert!(bytes.windows(11).any(|w| w == b"SMASKSECRET"), "the second page's mask lost its group");
}

/// A form the page draws shifted clear of the mark, whose own resources list a state naming the
/// original group: `again` makes the form select it.
fn a_form_naming_the_mask(again: bool) -> Document {
    let group = stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 300 300] /Group << /S /Transparency /CS /DeviceGray >> /Resources << /Font << /F1 5 0 R >> >>",
        b"1 g BT /F1 10 Tf 10 100 Td (SMASKSECRET) Tj ET",
    );
    let body: &[u8] = if again { b"q /GSF gs 0 0 0.6 rg 200 200 20 20 re f Q" } else { b"0 0 0.6 rg 200 200 20 20 re f" };
    let form = stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 300 300] /Matrix [1 0 0 1 150 0] /Resources << /ExtGState << /GSF << /SMask << /S /Luminosity /G 7 0 R >> >> >> >>",
        body,
    );
    one_page(
        b"q /GS0 gs 0 0 0.6 rg 0 0 300 300 re f Q /Fm1 Do",
        "/ExtGState << /GS0 << /SMask << /S /Luminosity /G 7 0 R >> >> >> /XObject << /Fm1 8 0 R >>",
        vec![group, form],
    )
}

#[test]
fn a_form_resource_state_does_not_keep_the_original_group() {
    let mut doc = a_form_naming_the_mask(false);
    mark(&mut doc, 0, &[MARK], "");
    let r = apply(&mut doc, None).unwrap();
    assert_eq!(r.glyphs, 11, "{r:?}");
    let bytes = write_full(&doc, &SaveOptions::default()).unwrap();
    assert!(!bytes.windows(11).any(|w| w == b"SMASKSECRET"), "the original group survived through a form's own resources");

    // A form that still paints through the original keeps it.
    let mut doc = a_form_naming_the_mask(true);
    mark(&mut doc, 0, &[MARK], "");
    apply(&mut doc, None).unwrap();
    let bytes = write_full(&doc, &SaveOptions::default()).unwrap();
    assert!(bytes.windows(11).any(|w| w == b"SMASKSECRET"), "the form's mask lost its group");
}

#[test]
fn a_state_inside_a_surviving_soft_mask_group_does_not_keep_the_original_group() {
    // GS1's group (object 8) draws nothing under the mark, so it survives as it is; its own
    // resources list an unused state naming the original group (object 7).
    let other = stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 300 300] /Group << /S /Transparency /CS /DeviceGray >> /Resources << /ExtGState << /GSI << /SMask << /S /Luminosity /G 7 0 R >> >> >> >>",
        b"1 g 150 150 150 150 re f",
    );
    let group = stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 300 300] /Group << /S /Transparency /CS /DeviceGray >> /Resources << /Font << /F1 5 0 R >> >>",
        b"1 g BT /F1 10 Tf 10 100 Td (SMASKSECRET) Tj ET",
    );
    let mut doc = one_page(
        b"q /GS0 gs 0 0 0.6 rg 0 0 300 300 re f Q q /GS1 gs 0 0 0.6 rg 200 200 20 20 re f Q",
        "/ExtGState << /GS0 << /SMask << /S /Luminosity /G 7 0 R >> >> /GS1 << /SMask << /S /Luminosity /G 8 0 R >> >> >>",
        vec![group, other],
    );
    mark(&mut doc, 0, &[MARK], "");
    let r = apply(&mut doc, None).unwrap();
    assert_eq!(r.glyphs, 11, "{r:?}");
    let bytes = write_full(&doc, &SaveOptions::default()).unwrap();
    assert!(!bytes.windows(11).any(|w| w == b"SMASKSECRET"), "the original group survived through another soft-mask group's resources");
}

#[test]
fn a_kept_original_group_does_not_keep_another_original_through_its_resources() {
    // Page 1 paints through two masks whose groups (7 and 8) both hold text under the mark, so
    // both are rewritten. Page 2 still paints through the original group 7, which keeps it; group
    // 7's own resources list an unused state naming the original group 8.
    let first = stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 300 300] /Group << /S /Transparency /CS /DeviceGray >> /Resources << /Font << /F1 5 0 R >> /ExtGState << /GSB << /SMask << /S /Luminosity /G 8 0 R >> >> >> >>",
        b"1 g BT /F1 10 Tf 10 100 Td (SMASKSECRET) Tj ET",
    );
    let second = stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 300 300] /Group << /S /Transparency /CS /DeviceGray >> /Resources << /Font << /F1 5 0 R >> >>",
        b"1 g BT /F1 10 Tf 10 100 Td (BMASKSECRET) Tj ET",
    );
    let masks = "/ExtGState << /GS0 << /SMask << /S /Luminosity /G 7 0 R >> >> /GS1 << /SMask << /S /Luminosity /G 8 0 R >> >> >>";
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R 9 0 R] /Count 2 >>".to_vec(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> {masks} >> >>").into_bytes(),
        stream("", b"q /GS0 gs 0 0 0.6 rg 0 0 300 300 re f Q q /GS1 gs 0 0 0.6 rg 0 0 300 300 re f Q"),
        FONT.replace("95 0 R", "6 0 R").into_bytes(),
        widths(),
        first,
        second,
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 10 0 R /Resources << /ExtGState << /GS0 << /SMask << /S /Luminosity /G 7 0 R >> >> >> >> >>".to_vec(),
        stream("", b"q /GS0 gs 0 0 0.6 rg 0 0 300 300 re f Q"),
    ]);
    mark(&mut doc, 0, &[MARK], "");
    let r = apply(&mut doc, None).unwrap();
    assert_eq!(r.glyphs, 22, "{r:?}");
    let bytes = write_full(&doc, &SaveOptions::default()).unwrap();
    assert!(bytes.windows(11).any(|w| w == b"SMASKSECRET"), "page 2's mask lost its group");
    assert!(!bytes.windows(11).any(|w| w == b"BMASKSECRET"), "the second original group survived through the kept one's resources");
}

#[test]
fn a_tiling_pattern_state_does_not_keep_the_original_group() {
    // The page fills with a tiling pattern (object 8) whose own resources list an unused state
    // naming the original group.
    let pattern = stream(
        "/Type /Pattern /PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 5 5] /XStep 5 /YStep 5 /Resources << /ExtGState << /GSP << /SMask << /S /Luminosity /G 7 0 R >> >> >> >>",
        b"0 0 5 5 re f",
    );
    let group = stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 300 300] /Group << /S /Transparency /CS /DeviceGray >> /Resources << /Font << /F1 5 0 R >> >>",
        b"1 g BT /F1 10 Tf 10 100 Td (SMASKSECRET) Tj ET",
    );
    let mut doc = one_page(
        b"q /GS0 gs 0 0 0.6 rg 0 0 300 300 re f Q /Pattern cs /P0 scn 200 200 20 20 re f",
        "/ExtGState << /GS0 << /SMask << /S /Luminosity /G 7 0 R >> >> >> /Pattern << /P0 8 0 R >>",
        vec![group, pattern],
    );
    mark(&mut doc, 0, &[MARK], "");
    let r = apply(&mut doc, None).unwrap();
    assert_eq!(r.glyphs, 11, "{r:?}");
    let bytes = write_full(&doc, &SaveOptions::default()).unwrap();
    assert!(!bytes.windows(11).any(|w| w == b"SMASKSECRET"), "the original group survived through a pattern's resources");
}

#[test]
fn a_state_a_resourceless_mask_group_selects_is_kept() {
    // Both pages inherit /A and /B. Page 1 paints through /B, whose group (object 7) is under the
    // mark. Page 2 paints only through /A, whose group (object 9) has no /Resources and selects /B
    // through them: page 2 still needs /B and the original group it masks with.
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R 8 0 R] /Count 2 /Resources << /Font << /F1 5 0 R >> /ExtGState << /A << /SMask << /S /Luminosity /G 9 0 R >> >> /B << /SMask << /S /Luminosity /G 7 0 R >> >> >> >> >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R >>".to_vec(),
        stream("", b"q /B gs 0 0 0.6 rg 0 0 300 300 re f Q"),
        FONT.replace("95 0 R", "6 0 R").into_bytes(),
        widths(),
        stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 300 300] /Group << /S /Transparency /CS /DeviceGray >> /Resources << /Font << /F1 5 0 R >> >>",
            b"1 g BT /F1 10 Tf 10 100 Td (SMASKSECRET) Tj ET",
        ),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 10 0 R >>".to_vec(),
        stream("/Type /XObject /Subtype /Form /BBox [0 0 300 300] /Group << /S /Transparency /CS /DeviceGray >>", b"/B gs 1 g 0 0 300 300 re f"),
        stream("", b"q /A gs 0 0 0.6 rg 0 0 300 300 re f Q"),
    ]);
    mark(&mut doc, 0, &[MARK], "");
    apply(&mut doc, None).unwrap();
    let bytes = write_full(&doc, &SaveOptions::default()).unwrap();
    assert!(bytes.windows(11).any(|w| w == b"SMASKSECRET"), "page 2's mask group lost the state it selects through its caller's resources");
}

#[test]
fn a_tiling_pattern_on_another_page_does_not_keep_the_original_group() {
    // Page 2 fills with a tiling pattern (object 8) whose own resources list an unused state
    // naming the original group (object 7), which page 1 rewrites.
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R 9 0 R] /Count 2 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> /ExtGState << /GS0 << /SMask << /S /Luminosity /G 7 0 R >> >> >> >> >>".to_vec(),
        stream("", b"q /GS0 gs 0 0 0.6 rg 0 0 300 300 re f Q"),
        FONT.replace("95 0 R", "6 0 R").into_bytes(),
        widths(),
        stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 300 300] /Group << /S /Transparency /CS /DeviceGray >> /Resources << /Font << /F1 5 0 R >> >>",
            b"1 g BT /F1 10 Tf 10 100 Td (SMASKSECRET) Tj ET",
        ),
        stream(
            "/Type /Pattern /PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 5 5] /XStep 5 /YStep 5 /Resources << /ExtGState << /GSP << /SMask << /S /Luminosity /G 7 0 R >> >> >> >>",
            b"0 0 5 5 re f",
        ),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 10 0 R /Resources << /Pattern << /P0 8 0 R >> >> >>".to_vec(),
        stream("", b"/Pattern cs /P0 scn 200 200 20 20 re f"),
    ]);
    mark(&mut doc, 0, &[MARK], "");
    apply(&mut doc, None).unwrap();
    let bytes = write_full(&doc, &SaveOptions::default()).unwrap();
    assert!(!bytes.windows(11).any(|w| w == b"SMASKSECRET"), "the original group survived through another page's pattern");
}

#[test]
fn a_soft_mask_group_named_through_a_chain_of_references_is_walked() {
    // `/G 8 0 R`, where object 8 is nothing but `7 0 R`, and object 7 is the group: the renderer
    // follows the chain and draws the group's text.
    let group = stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 300 300] /Group << /S /Transparency /CS /DeviceGray >> /Resources << /Font << /F1 5 0 R >> >>",
        b"1 g BT /F1 10 Tf 10 100 Td (SMASKSECRET) Tj ET",
    );
    let mut doc = one_page(
        b"q /GS0 gs 0 0 0.6 rg 0 0 300 300 re f Q",
        "/ExtGState << /GS0 << /SMask << /S /Luminosity /G 8 0 R >> >> >>",
        vec![group, b"7 0 R".to_vec()],
    );
    assert!(under(&mut doc, 0, &[MARK]) > 0, "verification counts the text of a group named through a chain");
    mark(&mut doc, 0, &[MARK], "");
    let r = apply(&mut doc, None).unwrap();
    assert!(r.glyphs > 0, "{r:?}");
    let bytes = write_full(&doc, &SaveOptions::default()).unwrap();
    assert!(!bytes.windows(11).any(|w| w == b"SMASKSECRET"), "the group's text survived through the chain");
}

#[test]
fn text_state_set_before_the_gs_does_not_move_the_soft_mask_group_text() {
    // The renderer draws the group from the initial text state, so a rise the page set before the
    // `gs` leaves the group's text where it is, under the mark.
    let group = stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 300 300] /Group << /S /Transparency /CS /DeviceGray >> /Resources << /Font << /F1 5 0 R >> >>",
        b"1 g BT /F1 10 Tf 10 100 Td (SMASKSECRET) Tj ET",
    );
    let mut doc = one_page(
        b"BT 200 Ts ET q /GS0 gs 0 0 0.6 rg 0 0 300 300 re f Q",
        "/ExtGState << /GS0 << /SMask << /S /Luminosity /G 7 0 R >> >> >>",
        vec![group],
    );
    assert!(under(&mut doc, 0, &[MARK]) > 0, "verification counts the group's text under the mark");
    mark(&mut doc, 0, &[MARK], "");
    apply(&mut doc, None).unwrap();
    let bytes = write_full(&doc, &SaveOptions::default()).unwrap();
    assert!(!bytes.windows(11).any(|w| w == b"SMASKSECRET"), "the group's text was judged where the page's rise put it");
}

/// A stroke far from the mark paints through a luminosity mask (`/BC [0]`) whose group draws
/// `paths`: the white ones let the stroke show.
fn mask_paths(paths: &[u8]) -> Document {
    let group = stream("/Type /XObject /Subtype /Form /BBox [0 0 300 300] /Group << /S /Transparency /CS /DeviceGray >>", paths);
    one_page(
        b"q /GS1 gs 0 0 0 RG 2 w 200 200 m 280 280 l S Q",
        "/ExtGState << /GS1 << /SMask << /S /Luminosity /BC [0] /G 7 0 R >> >> >>",
        vec![group],
    )
}

#[test]
fn a_path_in_a_soft_mask_group_reaching_past_a_mark_refuses_the_page() {
    // Removed whole, the page-sized white fill would leave the black backdrop and hide the stroke.
    // Drawn with lines it can't be cut, as a rectangle is (see below): the page is refused, and
    // the refusal says why.
    let mut doc = mask_paths(b"1 g 0 0 m 300 0 l 300 300 l 0 300 l h f");
    mark(&mut doc, 0, &[MARK], "");
    let err = apply(&mut doc, None).expect_err("the fill went, and with it what the mask lets paint outside the mark");
    assert!(matches!(&err, RedactError::PageRefused { page: 1, reason } if reason.contains("soft mask")), "{err}");

    // A path all under the mark still goes, and the white fill clear of it stays.
    let mut doc = mask_paths(b"1 g 150 150 150 150 re f 0 g 10 97 20 10 re f");
    mark(&mut doc, 0, &[MARK], "");
    let r = apply(&mut doc, None).unwrap();
    assert!(r.paths_removed > 0, "{r:?}");
}

#[test]
fn a_damaged_resourceless_mask_group_does_not_drop_a_state_it_may_select() {
    // As `a_state_a_resourceless_mask_group_selects_is_kept`, with page 2's group (object 9)
    // damaged partway, its `/B gs` past the damage: what it selects can't be told from what
    // decodes before it, so /B and the original group it masks with may not be dropped.
    let mut body = b"1 g 0 0 300 300 re f\n%".to_vec();
    let mut seed = 7u32;
    body.extend((0..4000).map(|_| {
        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        b'!' + ((seed >> 16) % 94) as u8
    }));
    body.extend_from_slice(b"\n/B gs 1 g 0 0 300 300 re f");
    let mut damaged = pdfcraft_filters::encode_flate(&body);
    damaged.truncate(damaged.len() / 2);
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R 8 0 R] /Count 2 /Resources << /Font << /F1 5 0 R >> /ExtGState << /A << /SMask << /S /Luminosity /G 9 0 R >> >> /B << /SMask << /S /Luminosity /G 7 0 R >> >> >> >> >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R >>".to_vec(),
        stream("", b"q /B gs 0 0 0.6 rg 0 0 300 300 re f Q"),
        FONT.replace("95 0 R", "6 0 R").into_bytes(),
        widths(),
        stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 300 300] /Group << /S /Transparency /CS /DeviceGray >> /Resources << /Font << /F1 5 0 R >> >>",
            b"1 g BT /F1 10 Tf 10 100 Td (SMASKSECRET) Tj ET",
        ),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 10 0 R >>".to_vec(),
        stream("/Type /XObject /Subtype /Form /BBox [0 0 300 300] /Group << /S /Transparency /CS /DeviceGray >> /Filter /FlateDecode", &damaged),
        stream("", b"q /A gs 0 0 0.6 rg 0 0 300 300 re f Q"),
    ]);
    mark(&mut doc, 0, &[MARK], "");
    // Refusing the page is safe; succeeding is only if page 2's mask keeps what it may select.
    let kept = apply(&mut doc, None).is_err() || write_full(&doc, &SaveOptions::default()).unwrap().windows(11).any(|w| w == b"SMASKSECRET");
    assert!(kept, "the state page 2's damaged group may select was dropped on what decoded before the damage");
}

#[test]
fn an_image_another_selected_mask_group_draws_keeps_its_page_resource() {
    // Two masks whose groups (objects 7 and 8) have no /Resources of their own, so draw `/Im0`
    // (object 9) through the page's. Group 7 draws it under the mark, where it goes; group 8 draws
    // it far from the mark, where it stays, so the page's /Im0 must stay for group 8.
    const KEPT: &[u8; 16] = b"KEEP-MASK-PIXELS";
    let first =
        stream("/Type /XObject /Subtype /Form /BBox [0 0 300 300] /Group << /S /Transparency /CS /DeviceGray >>", b"q 20 0 0 10 10 97 cm /Im0 Do Q");
    let second = stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 300 300] /Group << /S /Transparency /CS /DeviceGray >>",
        b"q 20 0 0 20 200 200 cm /Im0 Do Q",
    );
    let image = stream("/Type /XObject /Subtype /Image /Width 16 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8", KEPT);
    let mut doc = one_page(
        b"q /GA gs 0 0 0.6 rg 200 200 50 50 re f Q q /GB gs 0 0 0.6 rg 200 200 50 50 re f Q",
        "/ExtGState << /GA << /SMask << /S /Luminosity /G 7 0 R >> >> /GB << /SMask << /S /Luminosity /G 8 0 R >> >> >> /XObject << /Im0 9 0 R >>",
        vec![first, second, image],
    );
    mark(&mut doc, 0, &[MARK], "");
    let r = apply(&mut doc, None).unwrap();
    assert!(r.images_removed > 0, "{r:?}");
    let bytes = write_full(&doc, &SaveOptions { object_streams: false, ..SaveOptions::default() }).unwrap();
    assert!(bytes.windows(KEPT.len()).any(|w| w == KEPT), "group 8 lost the image it draws outside the mark");
}

/// A redacted group and a surviving group share the page tree's inherited resources: neither has
/// `/Resources`, so both draw `/Im0` (and group 7 its font) through what the page inherits.
/// Group 7 draws the text and the image under the mark; group 8 draws the image far from it.
/// After a full save and reopen, the surviving group still draws the image (it shows through
/// group 8's mask) and verification finds nothing under the mark.
#[test]
fn a_surviving_and_a_redacted_mask_group_sharing_inherited_resources() {
    const KEPT: &[u8; 16] = b"KEEP-MASK-PIXELS";
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 /Resources << /Font << /F1 5 0 R >> /XObject << /Im0 9 0 R >> /ExtGState << /GA << /SMask << /S /Luminosity /G 7 0 R >> >> /GB << /SMask << /S /Luminosity /G 8 0 R >> >> >> >> >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R >>".to_vec(),
        stream("", b"q /GA gs 0 0 0.6 rg 200 200 50 50 re f Q q /GB gs 0 0 0.6 rg 200 200 50 50 re f Q"),
        FONT.replace("95 0 R", "6 0 R").into_bytes(),
        widths(),
        stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 300 300] /Group << /S /Transparency /CS /DeviceGray >>",
            b"1 g BT /F1 10 Tf 10 100 Td (SMASKSECRET) Tj ET q 20 0 0 10 10 97 cm /Im0 Do Q",
        ),
        stream("/Type /XObject /Subtype /Form /BBox [0 0 300 300] /Group << /S /Transparency /CS /DeviceGray >>", b"q 20 0 0 20 200 200 cm /Im0 Do Q"),
        stream("/Type /XObject /Subtype /Image /Width 16 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8", KEPT),
    ]);
    assert!(under(&mut doc, 0, &[MARK]) > 0, "the text is under the mark before apply");
    mark(&mut doc, 0, &[MARK], "");
    let r = apply(&mut doc, None).unwrap();
    assert!(r.glyphs > 0, "{r:?}");

    let bytes = write_full(&doc, &SaveOptions { object_streams: false, ..SaveOptions::default() }).unwrap();
    assert!(!bytes.windows(11).any(|w| w == b"SMASKSECRET"), "the redacted group's text survived the save");
    assert!(bytes.windows(KEPT.len()).any(|w| w == KEPT), "the surviving group lost the image it draws outside the mark");
    let mut saved = Document::open(Arc::new(bytes.clone())).unwrap();
    assert_eq!(under(&mut saved, 0, &[MARK]), 0, "verification finds marked content after the reopen");

    // Group 8's mask lets the page's fill show where it draws the image, (200, 200) to (220, 220),
    // and nowhere else: the image still renders through the reopened file's resources.
    let mut renderer = pdfcraft_render::PageRenderer::new(Arc::new(bytes), pdfcraft_render::RenderConfig::default());
    let out = renderer.render(pdfcraft_render::RenderRequest { page: 0, scale: 1.0, ..Default::default() });
    assert!(out.error.is_none(), "the page renders: {:?}, warnings {:?}", out.error, out.warnings);
    let pixel = |x: u32, y_up: u32| {
        let i = (((out.height - 1 - y_up) * out.width + x) * 4) as usize;
        [out.rgba[i], out.rgba[i + 1], out.rgba[i + 2]]
    };
    assert_ne!(pixel(210, 210), [255, 255, 255], "the fill does not show where group 8 draws the image");
    assert_eq!(pixel(240, 240), [255, 255, 255], "the fill shows where no mask group draws");
}

/// Renders page 1 of `bytes` and tells whether the point (`x`, `y` up from the bottom) is dark.
fn dark_at(bytes: Vec<u8>, x: u32, y_up: u32) -> bool {
    let mut renderer = pdfcraft_render::PageRenderer::new(Arc::new(bytes), pdfcraft_render::RenderConfig::default());
    let out = renderer.render(pdfcraft_render::RenderRequest { page: 0, scale: 1.0, ..Default::default() });
    assert!(out.error.is_none(), "the page renders: {:?}, warnings {:?}", out.error, out.warnings);
    let i = (((out.height - 1 - y_up) * out.width + x) * 4) as usize;
    out.rgba[i..i + 3].iter().all(|&c| c < 128)
}

/// The rectangles a group's content fills, in its own space.
fn filled_rects(group: &[u8]) -> Vec<[f64; 4]> {
    pdfcraft_content::parse(group)
        .ops
        .iter()
        .filter(|op| op.is("re"))
        .filter_map(|op| op.nums::<4>())
        .map(|[x, y, w, h]| [x.min(x + w), y.min(y + h), x.max(x + w), y.max(y + h)])
        .collect()
}

#[test]
fn a_rectangle_in_a_soft_mask_group_reaching_past_a_mark_is_cut_around_it() {
    // The page-sized white fill, which lets the stroke show, keeps doing so everywhere but under
    // the mark, under a CTM that scales and flips it too.
    // The last swaps the axes (a quarter turn), the other way the CTM can keep them.
    for (paths, ctm) in [
        (&b"1 g 0 0 300 300 re f"[..], [1.0, 0.0, 0.0, 1.0, 0.0, 0.0]),
        (b"1 g -1 0 0 -2 300 300 cm 0 0 300 150 re f", [-1.0, 0.0, 0.0, -2.0, 300.0, 300.0]),
        (b"1 g 2 0 0 2 0 0 cm 0 0 150 150 re f", [2.0, 0.0, 0.0, 2.0, 0.0, 0.0]),
        (b"1 g 0 1 -1 0 300 0 cm 0 0 300 300 re f", [0.0, 1.0, -1.0, 0.0, 300.0, 0.0]),
    ] {
        let before = write_full(&mask_paths(paths), &SaveOptions::default()).unwrap();
        assert!(dark_at(before, 240, 240), "the stroke shows through the mask before apply");

        let mut doc = mask_paths(paths);
        mark(&mut doc, 0, &[MARK], "");
        let r = apply(&mut doc, None).unwrap_or_else(|e| panic!("{}: {e}", String::from_utf8_lossy(paths)));
        assert!(r.paths_removed > 0, "{r:?}");

        let bytes = write_full(&doc, &SaveOptions::default()).unwrap();
        assert!(dark_at(bytes.clone(), 240, 240), "{}: the stroke still shows through the mask", String::from_utf8_lossy(paths));
        let saved = Document::open(Arc::new(bytes)).unwrap();
        let page = pdfcraft_model::pages(&saved).swap_remove(0);
        let res = saved.resolve(page.dict.get(b"Resources").unwrap()).as_dict().cloned().unwrap();
        let states = saved.resolve(res.get(b"ExtGState").unwrap()).as_dict().cloned().unwrap();
        let (_, state) = states.iter().next().expect("a state is listed");
        let mask = saved.resolve(saved.resolve(state).as_dict().unwrap().get(b"SMask").unwrap()).as_dict().cloned().unwrap();
        let Object::Stream(group) = &*saved.get(mask.get(b"G").and_then(Object::as_ref).unwrap()) else { panic!("the group is a stream") };
        let rects = filled_rects(&group.decoded().unwrap());
        assert!(!rects.is_empty(), "the fill is kept outside the mark");
        let ctm = pdfcraft_content::Matrix(ctm);
        for r in rects {
            let b = ctm.bbox(r);
            let inside = b[0].max(MARK[0]) < b[2].min(MARK[2]) - 1e-6 && b[1].max(MARK[1]) < b[3].min(MARK[3]) - 1e-6;
            assert!(!inside, "a piece {b:?} still fills under the mark");
        }
    }
}

#[test]
fn an_appearance_listing_the_original_mask_state_refuses_the_redaction() {
    // A kept annotation's appearance (object 8) lists the page's state in /Resources of its own,
    // so nothing that walks the pages unlinks it: a full save would write the original group.
    let group = stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 300 300] /Group << /S /Transparency /CS /DeviceGray >> /Resources << /Font << /F1 5 0 R >> >>",
        b"1 g BT /F1 10 Tf 10 100 Td (SMASKSECRET) Tj ET",
    );
    let look = stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 20 20] /Resources << /ExtGState << /GS0 << /SMask << /S /Luminosity /G 7 0 R >> >> >> >>",
        b"q /GS0 gs 0 g 0 0 20 20 re f Q",
    );
    let annot = b"<< /Type /Annot /Subtype /Square /Rect [250 250 270 270] /AP << /N 8 0 R >> >>".to_vec();
    let mut doc = one_page(
        b"q /GS0 gs 0 0 0.6 rg 0 0 300 300 re f Q",
        "/ExtGState << /GS0 << /SMask << /S /Luminosity /G 7 0 R >> >> >>",
        vec![group, look, annot],
    );
    let page = pdfcraft_model::pages(&doc)[0].obj;
    doc.update_dict(page, |d| d.set(b"Annots".to_vec(), Object::Array(vec![Object::Ref(ObjRef::new(9, 0))]))).unwrap();
    mark(&mut doc, 0, &[MARK], "");
    match apply(&mut doc, None) {
        Err(e) => assert!(matches!(&e, RedactError::Refused(reason) if reason.contains("appearance")), "{e}"),
        Ok(_) => {
            let bytes = write_full(&doc, &SaveOptions { object_streams: false, ..SaveOptions::default() }).unwrap();
            assert!(!bytes.windows(11).any(|w| w == b"SMASKSECRET"), "apply succeeded, and the original group's text survived the save");
        }
    }
}

#[test]
fn an_image_a_resourceless_mask_group_draws_elsewhere_keeps_its_page_resource() {
    // The page draws /Im1 under the mark, which removes that drawing; the group, with no
    // /Resources of its own, draws the same image through the page's, far from the mark.
    let group = stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 300 300] /Group << /S /Transparency /CS /DeviceGray >>",
        b"q 50 0 0 50 200 200 cm /Im1 Do Q",
    );
    let image = stream("/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8", b"\xff");
    let mut doc = one_page(
        b"q 10 0 0 10 10 97 cm /Im1 Do Q q /GS1 gs 0 0 0 RG 2 w 200 200 m 280 280 l S Q",
        "/XObject << /Im1 8 0 R >> /ExtGState << /GS1 << /SMask << /S /Luminosity /BC [0] /G 7 0 R >> >> >>",
        vec![group, image],
    );
    let before = write_full(&doc, &SaveOptions::default()).unwrap();
    assert!(dark_at(before, 240, 240), "the stroke shows where the group draws the image");
    mark(&mut doc, 0, &[MARK], "");
    let r = apply(&mut doc, None).unwrap();
    assert!(r.images_removed > 0, "{r:?}");
    let bytes = write_full(&doc, &SaveOptions::default()).unwrap();
    assert!(dark_at(bytes, 240, 240), "the group lost the image it draws outside the mark");
}

#[test]
fn text_in_a_soft_mask_group_shown_before_any_font_refuses_the_page() {
    // A viewer that lets the group inherit the page's font may draw it; where can't be told.
    let group = stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 300 300] /Group << /S /Transparency /CS /DeviceGray >> /Resources << /Font << /F1 5 0 R >> >>",
        b"1 g BT 10 100 Td (SMASKSECRET) Tj ET",
    );
    let mut doc =
        one_page(b"q /GS0 gs 0 0 0.6 rg 0 0 300 300 re f Q", "/ExtGState << /GS0 << /SMask << /S /Luminosity /G 7 0 R >> >> >>", vec![group]);
    assert!(under(&mut doc, 0, &[MARK]) > 0, "verification counts it");
    mark(&mut doc, 0, &[MARK], "");
    let err = apply(&mut doc, None).expect_err("the text may show under the mark");
    assert!(matches!(&err, RedactError::PageRefused { reason, .. } if reason.contains("font")), "{err}");
}

/// The page's resources (object 7) name two mask states: /GS0, whose group (object 8) shows the
/// text under the mark, and /GS1, whose group (object 9) draws far from it. Group 9 lists a
/// Type 3 font (object 10) whose own /Resources is the page's original object, so the original
/// /GS0 and its group stay listed under that font once the page has its private copy. Apply must
/// not report success while the original group's text stays in the file.
#[test]
fn a_type3_font_a_surviving_mask_group_lists_does_not_keep_the_original_group() {
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources 7 0 R >>".to_vec(),
        stream("", b"q /GS0 gs 0 0 0.6 rg 0 0 300 300 re f Q q /GS1 gs 0 0 0.6 rg 200 200 50 50 re f Q"),
        FONT.replace("95 0 R", "6 0 R").into_bytes(),
        widths(),
        b"<< /Font << /F1 5 0 R >> /ExtGState << /GS0 << /SMask << /S /Luminosity /G 8 0 R >> >> /GS1 << /SMask << /S /Luminosity /G 9 0 R >> >> >> >>".to_vec(),
        stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 300 300] /Group << /S /Transparency /CS /DeviceGray >> /Resources << /Font << /F1 5 0 R >> >>",
            b"1 g BT /F1 10 Tf 10 100 Td (SMASKSECRET) Tj ET",
        ),
        stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 300 300] /Group << /S /Transparency /CS /DeviceGray >> /Resources << /Font << /T3 10 0 R >> >>",
            b"1 g 200 200 50 50 re f",
        ),
        b"<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] /FontMatrix [0.001 0 0 0.001 0 0] /CharProcs << /a 11 0 R >> /Encoding << /Differences [97 /a] >> /FirstChar 97 /LastChar 97 /Widths [1000] /Resources 7 0 R >>".to_vec(),
        stream("", b"1000 0 d0 0 0 1000 1000 re f"),
    ]);
    mark(&mut doc, 0, &[MARK], "");
    if apply(&mut doc, None).is_ok() {
        let bytes = write_full(&doc, &SaveOptions { object_streams: false, ..SaveOptions::default() }).unwrap();
        assert!(!bytes.windows(11).any(|w| w == b"SMASKSECRET"), "apply succeeded, and the original group's text survived the save");
    }
}

/// The content of the mask group the page's (only) state names, after a full save and reopen.
fn saved_group(doc: &Document) -> Vec<u8> {
    let bytes = write_full(doc, &SaveOptions::default()).unwrap();
    let saved = Document::open(Arc::new(bytes)).unwrap();
    let page = pdfcraft_model::pages(&saved).swap_remove(0);
    let res = saved.resolve(page.dict.get(b"Resources").unwrap()).as_dict().cloned().unwrap();
    let states = saved.resolve(res.get(b"ExtGState").unwrap()).as_dict().cloned().unwrap();
    let (_, state) = states.iter().next().expect("a state is listed");
    let mask = saved.resolve(saved.resolve(state).as_dict().unwrap().get(b"SMask").unwrap()).as_dict().cloned().unwrap();
    let Object::Stream(group) = &*saved.get(mask.get(b"G").and_then(Object::as_ref).unwrap()) else { panic!("the group is a stream") };
    group.decoded().unwrap()
}

#[test]
fn rectangles_a_cut_cannot_keep_painting_once_refuse_the_page() {
    // Even-odd with a second rectangle (a hole), and nonzero with two drawn opposite ways round
    // (which cancel): the pieces would not paint what the rectangles did.
    for paths in [&b"1 g 0 0 300 300 re 50 50 10 10 re f*"[..], b"1 g 0 0 300 300 re 300 0 -300 300 re f"] {
        let mut doc = mask_paths(paths);
        mark(&mut doc, 0, &[MARK], "");
        let err = apply(&mut doc, None).expect_err(&String::from_utf8_lossy(paths));
        assert!(matches!(&err, RedactError::PageRefused { reason, .. } if reason.contains("soft mask")), "{err}");
    }
}

#[test]
fn a_scaled_rectangle_cut_at_uneven_mark_edges_leaves_no_seam_and_stays_out_of_the_mark() {
    // Under a 300x scale the operands' rounding is worth 0.03 pt, and the mark's edges fall
    // between what they can say.
    let mark_box = [4.998, 94.992, 70.0, 110.004];
    let mut doc = mask_paths(b"1 g 300 0 0 300 0 0 cm 0 0 1 1 re f");
    mark(&mut doc, 0, &[mark_box], "");
    apply(&mut doc, None).unwrap();
    let group = saved_group(&doc);
    let ctm = pdfcraft_content::Matrix([300.0, 0.0, 0.0, 300.0, 0.0, 0.0]);
    let pieces: Vec<[f64; 4]> = filled_rects(&group).into_iter().map(|r| ctm.bbox(r)).collect();
    for b in &pieces {
        let meets = b[0].max(mark_box[0]) < b[2].min(mark_box[2]) && b[1].max(mark_box[1]) < b[3].min(mark_box[3]);
        assert!(!meets, "a piece {b:?} reaches into the mark");
    }
    // Every point clear of the mark is still filled: down a column left of it, and across a row
    // through it.
    let filled = |x: f64, y: f64| pieces.iter().any(|b| b[0] <= x && x <= b[2] && b[1] <= y && y <= b[3]);
    let clear = |x: f64, y: f64| x < mark_box[0] - 0.2 || x > mark_box[2] + 0.2 || y < mark_box[1] - 0.2 || y > mark_box[3] + 0.2;
    for i in 0..300_000 {
        let t = f64::from(i) / 1000.0;
        for (x, y) in [(2.0, t), (t, 100.0)] {
            assert!(!clear(x, y) || filled(x, y), "({x}, {y}) is no longer filled: {pieces:?}");
        }
    }
}

#[test]
fn a_rule_thinner_than_a_thousandth_crossing_a_mark_keeps_its_length_outside_it() {
    let mut doc = mask_paths(b"1 g 0 100 300 0.0005 re f");
    mark(&mut doc, 0, &[MARK], "");
    apply(&mut doc, None).unwrap();
    let rects = filled_rects(&saved_group(&doc));
    assert!(rects.iter().any(|r| r[2] <= MARK[0]), "the rule left of the mark is gone: {rects:?}");
    assert!(rects.iter().any(|r| r[0] >= MARK[2]), "the rule right of the mark is gone: {rects:?}");
}

#[test]
fn a_rectangle_with_no_area_crossing_a_mark_refuses_the_page() {
    // A viewer may paint it as a hairline; it can't be cut as a rectangle. (On its own its box
    // meets no mark; the fill below the mark gives the path one that does.)
    let mut doc = mask_paths(b"1 g 0 0 300 50 re 0 100 300 0 re f");
    mark(&mut doc, 0, &[MARK], "");
    let err = apply(&mut doc, None).expect_err("the hairline outside the mark would go");
    assert!(matches!(&err, RedactError::PageRefused { reason, .. } if reason.contains("soft mask")), "{err}");
}

#[test]
fn a_rectangle_whose_box_overflows_refuses_the_page() {
    let big = "9".repeat(300);
    let paths = format!("1 g {big} 0 0 1 0 0 cm 0 0 {big} 300 re f");
    let mut doc = mask_paths(paths.as_bytes());
    mark(&mut doc, 0, &[MARK], "");
    let err = apply(&mut doc, None).expect_err("a box that isn't finite can't be cut");
    assert!(matches!(&err, RedactError::PageRefused { reason, .. } if reason.contains("soft mask")), "{err}");
}

#[test]
fn a_fill_whose_rectangles_all_miss_the_mark_is_kept_as_written() {
    // An L: its box meets the mark, neither of its rectangles does.
    let paths = b"1 g 0 0 300 50 re 0 0 2 300 re f";
    let mut doc = mask_paths(paths);
    mark(&mut doc, 0, &[MARK], "");
    let r = apply(&mut doc, None).unwrap();
    assert_eq!((r.paths_removed, r.forms_rewritten), (0, 0), "nothing was cut, yet the report says so: {r:?}");
}

#[test]
fn one_page_cuts_its_mask_rectangles_into_a_bounded_number_of_pieces() {
    // 1,100 page-sized fills, each cut into four around the mark: 4,400 pieces, more than one page
    // writes. Dropping the fills past that would change the mask outside the mark, so the page is
    // refused, and the refusal says why.
    let paths = "1 g 0 0 300 300 re f ".repeat(1100);
    let mut doc = mask_paths(paths.as_bytes());
    mark(&mut doc, 0, &[MARK], "");
    let err = apply(&mut doc, None).expect_err("the fills past the allowance went, or were written past it");
    assert!(matches!(&err, RedactError::PageRefused { page: 1, reason } if reason.contains("soft mask")), "{err}");
}

/// Fills that the marks cover between them, though no one mark covers a fill, each cut around 600
/// thin marks and then two that cover the rest: no piece is written, but each cut looks at
/// thousands of pieces on the way. Past what one page may look at, the page is refused rather than
/// the work go on with every fill.
#[test]
fn cutting_fills_the_marks_cover_between_them_is_bounded_for_a_page() {
    let paths = "1 g 0 0 300 300 re f ".repeat(40);
    let mut doc = mask_paths(paths.as_bytes());
    let mut marks: Vec<[f64; 4]> = (0..600).map(|i| f64::from(i) * 0.5).map(|x| [x, -1.0, x + 0.1, 301.0]).collect();
    marks.extend([[-1.0, -1.0, 150.0, 301.0], [150.0, -1.0, 301.0, 301.0]]);
    mark(&mut doc, 0, &marks, "");
    let err = apply(&mut doc, None).expect_err("every cut ran however much it looked at");
    assert!(matches!(&err, RedactError::PageRefused { page: 1, reason } if reason.contains("soft mask")), "{err}");
}

#[test]
fn a_clip_in_a_soft_mask_group_whose_visible_part_is_under_a_mark_still_clips() {
    // The first path is the clip, and fills only where it can show, which is under the mark; it
    // reaches off the page to the left. The clip hides the second fill, far from the mark, so the
    // mask stays black there and the stroke doesn't show.
    let paths = b"1 g -20 97 70 10 re W f 150 150 150 150 re f";
    let before = write_full(&mask_paths(paths), &SaveOptions::default()).unwrap();
    assert!(!dark_at(before, 240, 240), "the clip hides the second fill before apply");
    let mut doc = mask_paths(paths);
    mark(&mut doc, 0, &[[0.0, 95.0, 70.0, 110.0]], "");
    let r = apply(&mut doc, None).unwrap();
    assert!(r.paths_removed > 0, "{r:?}");
    let bytes = write_full(&doc, &SaveOptions::default()).unwrap();
    assert!(!dark_at(bytes, 240, 240), "the clip went with its path, and the second fill now shapes the mask outside the mark");
}

#[test]
fn a_cut_along_an_axis_the_ctm_does_not_scale_stays_close_to_the_mark() {
    // Only y is magnified (1,000 times): the rounding of y operands is worth 0.1 pt, of x ones a
    // ten-thousandth. Along x, the pieces must reach the mark's edges as closely as for an
    // unscaled fill.
    let mut doc = mask_paths(b"1 g 1 0 0 1000 0 0 cm 0 0 300 0.3 re f");
    mark(&mut doc, 0, &[MARK], "");
    apply(&mut doc, None).unwrap();
    let ctm = pdfcraft_content::Matrix([1.0, 0.0, 0.0, 1000.0, 0.0, 0.0]);
    let pieces: Vec<[f64; 4]> = filled_rects(&saved_group(&doc)).into_iter().map(|r| ctm.bbox(r)).collect();
    // The pieces beside the mark, within its height.
    let beside = |p: &&[f64; 4]| p[1] < MARK[3] && p[3] > MARK[1];
    let left = pieces.iter().filter(beside).map(|p| p[2]).filter(|x| *x <= MARK[0]).fold(f64::MIN, f64::max);
    let right = pieces.iter().filter(beside).map(|p| p[0]).filter(|x| *x >= MARK[2]).fold(f64::MAX, f64::min);
    assert!(
        MARK[0] - left < 0.01 && right - MARK[2] < 0.01,
        "the x margin grew with the y scale: pieces end at {left} and start at {right}: {pieces:?}"
    );
}

#[test]
fn a_cut_whose_operands_cant_come_near_the_mark_refuses_the_page() {
    // A million times along y, a y operand's rounding is worth 100 pt: a cut can only clear the
    // mark by dropping that much of the fill outside it.
    let mut doc = mask_paths(b"1 g 1 0 0 1000000 0 0 cm 0 0 300 0.0003 re f");
    mark(&mut doc, 0, &[MARK], "");
    let err = apply(&mut doc, None).expect_err("the cut would drop the fill far from the mark");
    assert!(matches!(&err, RedactError::PageRefused { reason, .. } if reason.contains("soft mask")), "{err}");
}

#[test]
fn a_cut_piece_its_operands_cant_hold_refuses_the_page() {
    // 4,000 times along x, the strip of the fill right of the mark (about 0.15 pt) rounds to no
    // width as written: dropping it would change the mask outside the mark.
    let mut doc = mask_paths(b"1 g 4000 0 0 1 0 0 cm 0 0 0.01773775 300 re f");
    mark(&mut doc, 0, &[MARK], "");
    let err = apply(&mut doc, None).expect_err("the strip right of the mark would go");
    assert!(matches!(&err, RedactError::PageRefused { reason, .. } if reason.contains("soft mask")), "{err}");
}

#[test]
fn an_image_sample_reaching_past_a_mark_in_a_soft_mask_group_refuses_the_page() {
    // One white sample fills the page: clearing it, because the mark meets it, would make the mask
    // black everywhere and hide the stroke far from the mark.
    let group = stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 300 300] /Group << /S /Transparency /CS /DeviceGray >> /Resources << /XObject << /Im0 8 0 R >> >>",
        b"q 300 0 0 300 0 0 cm /Im0 Do Q",
    );
    let image = stream("/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8", b"\xff");
    let mut doc = one_page(
        b"q /GS1 gs 0 0 0 RG 2 w 200 200 m 280 280 l S Q",
        "/ExtGState << /GS1 << /SMask << /S /Luminosity /BC [0] /G 7 0 R >> >> >>",
        vec![group, image],
    );
    mark(&mut doc, 0, &[MARK], "");
    let err = apply(&mut doc, None).expect_err("the cleared sample would hide the stroke");
    assert!(matches!(&err, RedactError::PageRefused { reason, .. } if reason.contains("soft mask")), "{err}");

    // On the page, outside a mask, the sample is still cleared as before.
    let image = stream("/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8", b"\xff");
    let mut doc = one_page(b"q 300 0 0 300 0 0 cm /Im0 Do Q", "/XObject << /Im0 7 0 R >>", vec![image]);
    mark(&mut doc, 0, &[MARK], "");
    assert_eq!(apply(&mut doc, None).unwrap().images_cleared, 1);
}

#[test]
fn an_image_a_mask_group_with_its_subtype_by_reference_draws_elsewhere_keeps_its_page_resource() {
    // As `an_image_a_resourceless_mask_group_draws_elsewhere_keeps_its_page_resource`, with the
    // group's /Subtype given by reference (object 9), which a reader follows.
    let group = stream(
        "/Type /XObject /Subtype 9 0 R /BBox [0 0 300 300] /Group << /S /Transparency /CS /DeviceGray >>",
        b"q 50 0 0 50 200 200 cm /Im1 Do Q",
    );
    let image = stream("/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8", b"\xff");
    let mut doc = one_page(
        b"q 10 0 0 10 10 97 cm /Im1 Do Q q /GS1 gs 0 0 0 RG 2 w 200 200 m 280 280 l S Q",
        "/XObject << /Im1 8 0 R >> /ExtGState << /GS1 << /SMask << /S /Luminosity /BC [0] /G 7 0 R >> >> >>",
        vec![group, image, b"/Form".to_vec()],
    );
    let before = write_full(&doc, &SaveOptions::default()).unwrap();
    assert!(dark_at(before, 240, 240), "the stroke shows where the group draws the image");
    mark(&mut doc, 0, &[MARK], "");
    let r = apply(&mut doc, None).unwrap();
    assert!(r.images_removed > 0, "{r:?}");
    let bytes = write_full(&doc, &SaveOptions::default()).unwrap();
    assert!(dark_at(bytes, 240, 240), "the group lost the image it draws outside the mark");
}

#[test]
fn a_form_the_page_lists_but_never_draws_does_not_keep_the_original_group() {
    // As `a_form_naming_the_mask(true)`, but the page never draws the form (object 8): its state,
    // which it selects itself, names the original group, which no page then shows.
    let group = stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 300 300] /Group << /S /Transparency /CS /DeviceGray >> /Resources << /Font << /F1 5 0 R >> >>",
        b"1 g BT /F1 10 Tf 10 100 Td (SMASKSECRET) Tj ET",
    );
    let form = stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 300 300] /Resources << /ExtGState << /GSF << /SMask << /S /Luminosity /G 7 0 R >> >> >> >>",
        b"q /GSF gs 0 0 0.6 rg 200 200 20 20 re f Q",
    );
    let mut doc = one_page(
        b"q /GS0 gs 0 0 0.6 rg 0 0 300 300 re f Q",
        "/ExtGState << /GS0 << /SMask << /S /Luminosity /G 7 0 R >> >> >> /XObject << /Fm1 8 0 R >>",
        vec![group, form],
    );
    mark(&mut doc, 0, &[MARK], "");
    match apply(&mut doc, None) {
        Err(e) => assert!(matches!(&e, RedactError::Refused(reason) if reason.contains("soft mask")), "{e}"),
        Ok(_) => {
            let bytes = write_full(&doc, &SaveOptions { object_streams: false, ..SaveOptions::default() }).unwrap();
            assert!(!bytes.windows(11).any(|w| w == b"SMASKSECRET"), "apply succeeded, and the original group's text survived the save");
        }
    }
}

/// The second page selects the mask's state but paints nothing through it: it restores the state
/// first, or sets one with no soft mask. That keeps nothing of the original group: either it
/// leaves the saved file, or Apply refuses and changes nothing (#7884).
#[test]
fn a_mask_selected_but_not_painted_through_does_not_keep_the_original_group() {
    for second in [&b"q /GS0 gs Q 0 0 0.6 rg 0 0 10 10 re f"[..], b"q /GS0 gs /GS1 gs 0 0 0.6 rg 0 0 10 10 re f Q"] {
        let case = String::from_utf8_lossy(second);
        let mut doc = two_pages_sharing_the_mask(second);
        mark(&mut doc, 0, &[MARK], "");
        let before = write_full(&doc, &SaveOptions::default()).unwrap();
        match apply(&mut doc, None) {
            Err(e) => {
                assert!(matches!(&e, RedactError::Refused(_)), "{case}: {e}");
                assert!(write_full(&doc, &SaveOptions::default()).unwrap() == before, "{case}: a refused redaction changes nothing");
            }
            Ok(_) => {
                let bytes = write_full(&doc, &SaveOptions { object_streams: false, ..SaveOptions::default() }).unwrap();
                assert!(!bytes.windows(11).any(|w| w == b"SMASKSECRET"), "{case}: the original group's text survived the save");
            }
        }
    }
}

/// `masked_page` and a second page whose own resources list the original group as the form /Fm
/// and draw `second`.
fn second_page_listing_the_group_as_a_form(second: &[u8]) -> Document {
    pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R 8 0 R] /Count 2 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> /ExtGState << /GS0 << /SMask << /S /Luminosity /G 7 0 R >> >> >> >> >>".to_vec(),
        stream("", b"q /GS0 gs 0 0 0.6 rg 0 0 300 300 re f Q"),
        FONT.replace("95 0 R", "6 0 R").into_bytes(),
        widths(),
        stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 300 300] /Group << /S /Transparency /CS /DeviceGray >> /Resources << /Font << /F1 5 0 R >> >>",
            b"1 g BT /F1 10 Tf 10 100 Td (SMASKSECRET) Tj ET",
        ),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 9 0 R /Resources << /XObject << /Fm 7 0 R >> >> >>".to_vec(),
        stream("", second),
    ])
}

/// The second page draws the original group itself as a form (`Do`), clear of any mark: it still
/// shows it, so the redaction keeps it for that page, as it does for a page that paints through
/// it as a mask (#7884). One that only lists it, drawing nothing, keeps nothing.
#[test]
fn a_page_drawing_the_original_group_as_a_form_keeps_it() {
    let mut doc = second_page_listing_the_group_as_a_form(b"q 1 0 0 1 100 100 cm /Fm Do Q");
    mark(&mut doc, 0, &[MARK], "");
    let r = apply(&mut doc, None).unwrap();
    assert_eq!(r.glyphs, 11, "{r:?}");
    assert!(content(&doc, 1).contains("/Fm Do"), "the second page no longer draws the form");
    let bytes = write_full(&doc, &SaveOptions { object_streams: false, ..SaveOptions::default() }).unwrap();
    assert!(bytes.windows(11).any(|w| w == b"SMASKSECRET"), "the second page lost the form it draws");

    let mut doc = second_page_listing_the_group_as_a_form(b"0 0 0.6 rg 0 0 10 10 re f");
    mark(&mut doc, 0, &[MARK], "");
    let before = write_full(&doc, &SaveOptions::default()).unwrap();
    match apply(&mut doc, None) {
        Err(e) => {
            assert!(matches!(&e, RedactError::Refused(_)), "{e}");
            assert!(write_full(&doc, &SaveOptions::default()).unwrap() == before, "a refused redaction changes nothing");
        }
        Ok(_) => {
            let bytes = write_full(&doc, &SaveOptions { object_streams: false, ..SaveOptions::default() }).unwrap();
            assert!(!bytes.windows(11).any(|w| w == b"SMASKSECRET"), "a form only listed kept the original group");
        }
    }
}

/// The second page selects a tiling pattern whose cell paints through the original group's mask,
/// but paints nothing with the pattern: it sets another colour first, or restores the state. That
/// keeps nothing of the group: either it leaves the saved file, or Apply refuses and changes
/// nothing. Painting with the pattern keeps it (#7884).
#[test]
fn a_pattern_selected_but_not_painted_with_does_not_keep_the_original_group() {
    let doc = |second: &[u8]| {
        pdf(vec![
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R 9 0 R] /Count 2 >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> /ExtGState << /GS0 << /SMask << /S /Luminosity /G 7 0 R >> >> >> >> >>".to_vec(),
            stream("", b"q /GS0 gs 0 0 0.6 rg 0 0 300 300 re f Q"),
            FONT.replace("95 0 R", "6 0 R").into_bytes(),
            widths(),
            stream(
                "/Type /XObject /Subtype /Form /BBox [0 0 300 300] /Group << /S /Transparency /CS /DeviceGray >> /Resources << /Font << /F1 5 0 R >> >>",
                b"1 g BT /F1 10 Tf 10 100 Td (SMASKSECRET) Tj ET",
            ),
            stream(
                "/Type /Pattern /PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 5 5] /XStep 5 /YStep 5 /Resources << /ExtGState << /GSP << /SMask << /S /Luminosity /G 7 0 R >> >> >> >>",
                b"/GSP gs 0 0 5 5 re f",
            ),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 10 0 R /Resources << /Pattern << /P0 8 0 R >> >> >>".to_vec(),
            stream("", second),
        ])
    };
    for second in [&b"/Pattern cs /P0 scn 0 g 200 200 20 20 re f"[..], b"q /Pattern cs /P0 scn Q 200 200 20 20 re f"] {
        let case = String::from_utf8_lossy(second);
        let mut doc = doc(second);
        mark(&mut doc, 0, &[MARK], "");
        let before = write_full(&doc, &SaveOptions::default()).unwrap();
        match apply(&mut doc, None) {
            Err(e) => {
                assert!(matches!(&e, RedactError::Refused(_)), "{case}: {e}");
                assert!(write_full(&doc, &SaveOptions::default()).unwrap() == before, "{case}: a refused redaction changes nothing");
            }
            Ok(_) => {
                let bytes = write_full(&doc, &SaveOptions { object_streams: false, ..SaveOptions::default() }).unwrap();
                assert!(!bytes.windows(11).any(|w| w == b"SMASKSECRET"), "{case}: the original group's text survived the save");
            }
        }
    }
    let mut doc = doc(b"/Pattern cs /P0 scn 200 200 20 20 re f");
    mark(&mut doc, 0, &[MARK], "");
    apply(&mut doc, None).unwrap();
    let bytes = write_full(&doc, &SaveOptions { object_streams: false, ..SaveOptions::default() }).unwrap();
    assert!(bytes.windows(11).any(|w| w == b"SMASKSECRET"), "the pattern the second page paints with lost its mask's group");
}

/// The second page is listed under two /Pages nodes with resources, only the first listing the
/// mask's state; the page names that one as its `/Parent` and paints through the mask with what it
/// inherits from it. The page tree can't say which node's pages draw through which dictionary, so
/// the node the page inherits from keeps the state it paints through, or the redaction refuses and
/// changes nothing (#7884).
#[test]
fn a_page_listed_twice_keeps_the_mask_state_it_inherits() {
    let state = "/ExtGState << /GS0 << /SMask << /S /Luminosity /G 7 0 R >> >> >>";
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R 8 0 R 9 0 R] /Count 2 >>".to_vec(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> {state} >> >>")
            .into_bytes(),
        stream("", b"q /GS0 gs 0 0 0.6 rg 0 0 300 300 re f Q"),
        FONT.replace("95 0 R", "6 0 R").into_bytes(),
        widths(),
        stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 300 300] /Group << /S /Transparency /CS /DeviceGray >> /Resources << /Font << /F1 5 0 R >> >>",
            b"1 g BT /F1 10 Tf 10 100 Td (SMASKSECRET) Tj ET",
        ),
        format!("<< /Type /Pages /Parent 2 0 R /Kids [10 0 R] /Count 1 /Resources << {state} >> >>").into_bytes(),
        b"<< /Type /Pages /Parent 2 0 R /Kids [10 0 R] /Count 1 /Resources << /ExtGState << >> >> >>".to_vec(),
        b"<< /Type /Page /Parent 8 0 R /MediaBox [0 0 300 300] /Contents 11 0 R >>".to_vec(),
        stream("", b"q /GS0 gs 0 0 0.6 rg 200 200 20 20 re f Q"),
    ]);
    mark(&mut doc, 0, &[MARK], "");
    let before = write_full(&doc, &SaveOptions::default()).unwrap();
    match apply(&mut doc, None) {
        Err(e) => {
            assert!(matches!(&e, RedactError::Refused(_) | RedactError::PageRefused { .. }), "{e}");
            assert!(write_full(&doc, &SaveOptions::default()).unwrap() == before, "a refused redaction changes nothing");
        }
        Ok(_) => {
            let node = doc.get(ObjRef::new(8, 0));
            let res = node.as_dict().and_then(|d| d.get(b"Resources")).map(|r| doc.resolve(r)).and_then(|r| r.as_dict().cloned()).unwrap_or_default();
            let states = res.get(b"ExtGState").map(|s| doc.resolve(s)).and_then(|s| s.as_dict().cloned()).unwrap_or_default();
            assert!(states.get(b"GS0").is_some(), "the node the second page inherits from lost the state it paints through");
        }
    }
}
