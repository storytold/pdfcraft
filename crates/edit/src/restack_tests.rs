//! Regression tests for paint-order restacking of paragraphs, pictures and added items.

use super::*;

#[test]
fn restacking_a_paragraph_takes_its_colour_and_box_along() {
    let mut doc = text_page(
        "q 1 0 0 rg 0 0 30 30 re f Q \
         q 0 0 50 50 re W n 0 0 1 rg BT /F1 12 Tf 50 600 Td (Low) Tj ET Q \
         q 0 0 60 60 re W n BT /F1 12 Tf 150 600 Td (High) Tj ET Q",
    );
    assert_eq!(editable_objects(&doc, 0).unwrap().iter().filter(|o| o.target.kind == ObjectKind::Text).count(), 2);
    restack_object(&mut doc, 0, ObjectTarget { kind: ObjectKind::Text, index: 0 }, Restack::Front).unwrap();
    let doc = reopen(&doc);
    let lines = text::text_lines(&doc, 0).unwrap();
    assert_eq!(lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(), ["High", "Low"]);
    // Both paragraphs keep their place and colour.
    assert!(lines.iter().any(|l| l.text == "Low" && (l.rect[0] - 50.0).abs() < 0.01), "{lines:?}");
    let content = String::from_utf8_lossy(&page_content_bytes(&doc, 0)).into_owned();
    assert!(content.contains("0 0 1 rg"), "{content}");
    assert!(content.contains("50 50 re"), "{content}");
}

#[test]
fn restacking_an_added_item_keeps_it_editable_and_in_place() {
    let mut doc = text_page("BT /F1 12 Tf 40 400 Td (Native) Tj ET");
    added::add_content(
        &mut doc,
        0,
        &Content::Text(added::AddedText { text: "Added label".into(), rect: [50.0, 300.0, 200.0, 330.0], ..Default::default() }),
    )
    .unwrap();
    let before: std::collections::BTreeMap<_, _> = text::text_lines(&doc, 0).unwrap().into_iter().map(|l| (l.text.clone(), l.rect)).collect();
    let added_target = editable_objects(&doc, 0).unwrap().iter().find(|o| o.target.kind == ObjectKind::Added).unwrap().target;
    restack_object(&mut doc, 0, added_target, Restack::Back).unwrap();
    let after = text::text_lines(&doc, 0).unwrap();
    for line in &after {
        let old = before.get(&line.text).unwrap_or_else(|| panic!("{} vanished", line.text));
        assert!(close(line.rect, *old), "{} moved: {:?} -> {:?}", line.text, old, line.rect);
    }
    assert_eq!(after.first().map(|l| l.text.as_str()), Some("Added label"), "it is the first content now");
    assert_eq!(added::list_added(&doc).iter().filter(|a| a.page == 0).count(), 1);
    // Still editable: moving it now shifts only its own text.
    let target = editable_objects(&doc, 0).unwrap().iter().find(|o| o.target.kind == ObjectKind::Added).unwrap().target;
    move_objects(&mut doc, 0, &[target], [10.0, 0.0]).unwrap();
    let moved = text::text_lines(&doc, 0).unwrap();
    assert!(moved.iter().any(|l| l.text == "Added label" && (l.rect[0] - 60.0).abs() < 0.01), "{moved:?}");
}

#[test]
fn restacking_refuses_an_unknown_object_and_a_shared_text_object() {
    let mut doc = text_page("BT /F1 12 Tf 50 600 Td (One) Tj 0 -200 Td (Two) Tj ET");
    let before = write_full(&doc, &SaveOptions::default()).unwrap();
    assert!(restack_object(&mut doc, 0, ObjectTarget { kind: ObjectKind::Text, index: 9 }, Restack::Front).is_err());
    assert!(restack_object(&mut doc, 0, ObjectTarget { kind: ObjectKind::Text, index: 0 }, Restack::Front).is_err());
    assert_eq!(write_full(&doc, &SaveOptions::default()).unwrap(), before);
}

#[test]
fn restacking_an_image_keeps_its_place_in_scoped_and_shared_content() {
    let rects = |doc: &Document| images::page_images(doc, 0).unwrap().into_iter().map(|i| i.rect).collect::<Vec<_>>();
    for content in
        ["q 200 0 0 100 100 100 cm /Im0 Do Q q 200 0 0 100 300 100 cm /Im0 Do Q", "200 0 0 100 100 100 cm /Im0 Do 1 0 0 1 1 0 cm /Im0 Do"]
    {
        let mut doc = image_page_with(content);
        let before = rects(&doc);
        assert_eq!(before.len(), 2, "{content}");
        restack_object(&mut doc, 0, ObjectTarget { kind: ObjectKind::Image, index: 0 }, Restack::Forward).unwrap();
        let doc = reopen(&doc);
        let after = rects(&doc);
        let mut sorted_before = before.clone();
        sorted_before.sort_by(|a, b| a[0].total_cmp(&b[0]));
        let mut sorted_after = after.clone();
        sorted_after.sort_by(|a, b| a[0].total_cmp(&b[0]));
        assert_eq!(sorted_after, sorted_before, "{content}");
        assert_eq!(after[0], before[1], "the second picture is drawn first now: {content}");
    }
}

/// Moving a paragraph across another one drawn in the same content stream takes the whole
/// `BT … ET` object along: it must not insert its operators inside the neighbour's text object,
/// which would join both paragraphs on one row.
#[test]
fn restacking_a_paragraph_between_paragraphs_keeps_both_whole() {
    let mut doc = text_page("BT /F1 18 Tf 40 430 Td (Group headline) Tj ET BT /F1 12 Tf 240 90 Td (Keep here) Tj ET");
    let before: Vec<_> = editable_objects(&doc, 0).unwrap().into_iter().map(|o| (o.text, o.rect)).collect();
    restack_object(&mut doc, 0, ObjectTarget { kind: ObjectKind::Text, index: 1 }, Restack::Backward).unwrap();
    let after = editable_objects(&doc, 0).unwrap();
    assert_eq!(after.len(), 2, "both paragraphs stay separate: {after:?}");
    for (text, rect) in &before {
        let object = after.iter().find(|o| o.text == *text).unwrap_or_else(|| panic!("{text:?} vanished"));
        assert!(close(object.rect, *rect), "{text:?} moved: {rect:?} -> {:?}", object.rect);
    }
    assert_eq!(after[0].text.as_deref(), Some("Keep here"), "it is painted first now");
    let content = String::from_utf8_lossy(&page_content_bytes(&doc, 0)).into_owned();
    assert_eq!(content.matches("(Keep here) Tj").count(), 1, "{content}");
    assert_eq!(content.matches("(Group headline) Tj").count(), 1, "{content}");
    // And forward again, from the first level.
    restack_object(&mut doc, 0, ObjectTarget { kind: ObjectKind::Text, index: 0 }, Restack::Forward).unwrap();
    let back = editable_objects(&doc, 0).unwrap();
    assert_eq!(back.len(), 2);
    assert_eq!(back[0].text.as_deref(), Some("Group headline"));
}

/// An image listed after an added one is restacked by the index the inventory gives it.
#[test]
fn restacking_an_image_uses_its_listed_index_after_an_added_item() {
    let mut doc = image_page_with("q 200 0 0 100 100 100 cm /Im0 Do Q q 200 0 0 100 300 100 cm /Im0 Do Q");
    added::add_content(&mut doc, 0, &Content::Image(AddedImage::new([10.0, 10.0, 110.0, 60.0], pdfcraft_cos::ObjRef::new(6, 0)))).unwrap();
    let added_target = editable_objects(&doc, 0).unwrap().iter().find(|o| o.target.kind == ObjectKind::Added).unwrap().target;
    restack_object(&mut doc, 0, added_target, Restack::Back).unwrap();
    let images: Vec<_> = editable_objects(&doc, 0).unwrap().into_iter().filter(|o| o.target.kind == ObjectKind::Image).collect();
    assert_eq!(images.len(), 2);
    assert!(images[0].target.index > 0, "the added image takes an index of its own: {images:?}");
    assert!(restack_object(&mut doc, 0, images[0].target, Restack::Front).unwrap());
}

/// A text object can set the fill colour that later paths inherit: moving it away would leave
/// them in the initial colour, so the move is refused.
#[test]
fn moving_text_that_sets_colour_for_later_paint_is_refused() {
    let mut doc = text_page("BT 0 0 1 rg /F1 12 Tf 72 700 Td (Blue label) Tj ET 100 100 20 20 re f");
    let before = page_content_bytes(&doc, 0);
    let error = restack_object(&mut doc, 0, ObjectTarget { kind: ObjectKind::Text, index: 0 }, Restack::Front).unwrap_err();
    assert!(error.to_string().contains("colour or graphics state"), "{error}");
    assert_eq!(page_content_bytes(&doc, 0), before, "a refused move leaves the page unchanged");
}

/// Line parameters keep their own provenance: a later line cap does not reset the width.
#[test]
fn moving_text_that_sets_line_width_for_later_strokes_is_refused() {
    let mut doc = text_page("BT 8 w /F1 12 Tf 72 700 Td (Label) Tj ET 1 J 100 100 m 200 100 l S");
    let error = restack_object(&mut doc, 0, ObjectTarget { kind: ObjectKind::Text, index: 0 }, Restack::Front).unwrap_err();
    assert!(error.to_string().contains("colour or graphics state"), "{error}");
}

/// An ordinary image paints its own samples, so line state set inside a moved paragraph is not a
/// dependency of an unselected `Do`.
#[test]
fn moving_text_past_an_ordinary_image_is_allowed() {
    let mut doc = image_page_with("BT 8 w /F1 12 Tf 72 700 Td (Label) Tj ET q 200 0 0 100 100 100 cm /Im0 Do Q");
    assert!(restack_object(&mut doc, 0, ObjectTarget { kind: ObjectKind::Text, index: 0 }, Restack::Front).unwrap());
}

/// An image without its own `/Intent` inherits the rendering intent: moving the text that sets
/// `ri` away would change its colour conversion, so the move is refused.
#[test]
fn moving_text_that_sets_the_rendering_intent_for_an_image_is_refused() {
    let mut doc = image_page_with("BT /Saturation ri /F1 12 Tf 72 700 Td (Label) Tj ET q 200 0 0 100 100 100 cm /Im0 Do Q");
    let error = restack_object(&mut doc, 0, ObjectTarget { kind: ObjectKind::Text, index: 0 }, Restack::Front).unwrap_err();
    assert!(error.to_string().contains("colour or graphics state"), "{error}");
}

/// A null `/Intent` entry is absent, as with any other dictionary entry: the image still uses the
/// rendering intent in force.
#[test]
fn moving_text_that_sets_the_rendering_intent_past_an_image_with_null_intent_is_refused() {
    let mut doc = image_page_with_image(
        "BT /Saturation ri /F1 12 Tf 72 700 Td (Label) Tj ET q 200 0 0 100 100 100 cm /Im0 Do Q",
        "<< /Type /XObject /Subtype /Image /Width 4 /Height 2 /ColorSpace /DeviceGray /BitsPerComponent 8 /Intent null /Length 8 >>\nstream\n\u{0}\u{0}\u{0}\u{0}\u{0}\u{0}\u{0}\u{0}\nendstream",
    );
    let error = restack_object(&mut doc, 0, ObjectTarget { kind: ObjectKind::Text, index: 0 }, Restack::Front).unwrap_err();
    assert!(error.to_string().contains("colour or graphics state"), "{error}");
}

/// An image that carries its own `/Intent` does not depend on the rendering intent in force.
#[test]
fn moving_text_that_sets_the_rendering_intent_past_an_image_with_its_own_intent_is_allowed() {
    let mut doc = image_page_with_image(
        "BT /Saturation ri /F1 12 Tf 72 700 Td (Label) Tj ET q 200 0 0 100 100 100 cm /Im0 Do Q",
        "<< /Type /XObject /Subtype /Image /Width 4 /Height 2 /ColorSpace /DeviceGray /BitsPerComponent 8 /Intent /RelativeColorimetric /Length 8 >>\nstream\n\u{0}\u{0}\u{0}\u{0}\u{0}\u{0}\u{0}\u{0}\nendstream",
    );
    assert!(restack_object(&mut doc, 0, ObjectTarget { kind: ObjectKind::Text, index: 0 }, Restack::Front).unwrap());
}

/// An image mask paints with the nonstroking colour, so fill state set inside a moved paragraph is
/// still a dependency.
#[test]
fn moving_text_past_an_image_mask_still_refuses() {
    let mut doc = stencil_page_with("BT 0 0 1 rg /F1 12 Tf 72 700 Td (Label) Tj ET q 200 0 0 100 100 100 cm /Im0 Do Q");
    let error = restack_object(&mut doc, 0, ObjectTarget { kind: ObjectKind::Text, index: 0 }, Restack::Front).unwrap_err();
    assert!(error.to_string().contains("colour or graphics state"), "{error}");
}

/// A Form XObject inherits the full graphics state, so the conservative dependency stays.
#[test]
fn moving_text_past_a_form_still_refuses() {
    let mut doc = form_page_with("BT 8 w /F1 12 Tf 72 700 Td (Label) Tj ET q 200 0 0 100 100 100 cm /Fm0 Do Q");
    let error = restack_object(&mut doc, 0, ObjectTarget { kind: ObjectKind::Text, index: 0 }, Restack::Front).unwrap_err();
    assert!(error.to_string().contains("colour or graphics state"), "{error}");
}

/// Text state other than the font is inherited too: character spacing is not reset by `Tf`.
#[test]
fn moving_text_that_sets_character_spacing_for_later_text_is_refused() {
    let mut doc = text_page("BT 20 Tc /F1 12 Tf 72 700 Td (A) Tj ET BT /F1 12 Tf 72 300 Td (BBBB) Tj ET");
    let error = restack_object(&mut doc, 0, ObjectTarget { kind: ObjectKind::Text, index: 0 }, Restack::Front).unwrap_err();
    assert!(error.to_string().contains("colour or graphics state"), "{error}");
}
