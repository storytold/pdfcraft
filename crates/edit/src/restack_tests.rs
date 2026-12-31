//! Regression tests for paint-order restacking of paragraphs, pictures and added items.

use super::*;

#[test]
fn restacking_a_paragraph_takes_its_colour_and_box_along() {
    let mut doc = text_page(
        "q 1 0 0 rg 0 0 30 30 re f Q \
         q 0 590 80 50 re W n 0 0 1 rg BT /F1 40 Tf 50 600 Td (Low) Tj ET Q \
         q 0 0 60 60 re W n BT /F1 12 Tf 150 500 Td (High) Tj ET Q",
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
    assert!(content.contains("0 590 80 50 re"), "{content}");
    // The clip cuts across the glyphs of "Low" (x 50 to about 123, clipped at 80): after the move the
    // part inside it is still blue and the rest is still cut away.
    let bytes = write_incremental(&doc, &SaveOptions::default()).unwrap();
    let mut renderer = pdfcraft_render::PageRenderer::new(Arc::new(bytes), pdfcraft_render::RenderConfig::default());
    let page =
        renderer.render(pdfcraft_render::RenderRequest { page: 0, kind: pdfcraft_render::RequestKind::Pixels, scale: 1.0, ..Default::default() });
    let blue = |x: u32, y: u32| {
        let at = ((y * page.width + x) * 4) as usize;
        let [red, green, blue] = [page.rgba[at], page.rgba[at + 1], page.rgba[at + 2]].map(i32::from);
        blue > red + 100 && blue > green + 100
    };
    // The text is drawn between 170 and 200 pixels from the top (the baseline is at y 600 of 800).
    let rows = 165..205;
    assert!((50..80).any(|x| rows.clone().any(|y| blue(x, y))), "the visible part is blue");
    assert!(!(81..140).any(|x| rows.clone().any(|y| blue(x, y))), "the rest is clipped away");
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
    assert_eq!(
        after.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(),
        vec!["Added label", "Native"],
        "the added label is first and the native paragraph stays"
    );
    assert_eq!(added::list_added(&doc).iter().filter(|a| a.page == 0).count(), 1);
    // Still editable: moving it now shifts only its own text.
    let target = editable_objects(&doc, 0).unwrap().iter().find(|o| o.target.kind == ObjectKind::Added).unwrap().target;
    move_objects(&mut doc, 0, &[target], [10.0, 0.0]).unwrap();
    let moved = text::text_lines(&doc, 0).unwrap();
    assert!(moved.iter().any(|l| l.text == "Added label" && (l.rect[0] - 60.0).abs() < 0.01), "{moved:?}");
    let native = moved.iter().find(|l| l.text == "Native").unwrap_or_else(|| panic!("Native vanished: {moved:?}"));
    assert!(close(native.rect, before["Native"]), "Native moved: {:?} -> {:?}", before["Native"], native.rect);
}

#[test]
fn restacking_refuses_an_unknown_object_and_a_shared_text_object() {
    let mut doc = text_page("BT /F1 12 Tf 50 600 Td (One) Tj 0 -200 Td (Two) Tj ET");
    let before = write_full(&doc, &SaveOptions::default()).unwrap();
    assert!(restack_object(&mut doc, 0, ObjectTarget { kind: ObjectKind::Text, index: 9 }, Restack::Front).is_err());
    assert!(restack_object(&mut doc, 0, ObjectTarget { kind: ObjectKind::Text, index: 0 }, Restack::Front).is_err());
    assert_eq!(write_full(&doc, &SaveOptions::default()).unwrap(), before);
}

/// A paragraph drawn in its own `q … Q` inside a `BT … ET` it shares with another paragraph is a
/// shared text object too: a move must not copy its `q … Q` out of the text object, which would
/// leave text shown outside `BT … ET`. It is refused, or moved with the whole text object.
#[test]
fn restacking_a_scoped_paragraph_in_a_shared_text_object_keeps_text_inside_bt_et() {
    let shows_outside_text = |content: &str| {
        let mut depth = 0i32;
        content.split_whitespace().any(|token| {
            match token {
                "BT" => depth += 1,
                "ET" => depth -= 1,
                _ => {}
            }
            matches!(token, "Tj" | "TJ" | "'" | "\"") && depth == 0
        })
    };
    for content in [
        "BT /F1 12 Tf 50 600 Td q 1 0 0 rg (One) Tj Q 0 -200 Td (Two) Tj ET",
        "BT /F1 12 Tf 50 600 Td (Two) Tj 0 -200 Td q 1 0 0 rg (One) Tj Q ET",
        // The other paragraph leaves the text matrix where the scoped one is drawn, so a copy of
        // its `q … Q` after `ET` would still be found at its place.
        "BT /F1 12 Tf q 1 0 0 rg 1 0 0 1 50 600 Tm (One) Tj Q 1 0 0 1 50 200 Tm (Two) Tj 1 0 0 1 50 600 Tm ET",
    ] {
        for index in 0..2 {
            let mut doc = text_page(content);
            let before = page_content_bytes(&doc, 0);
            let moved = restack_object(&mut doc, 0, ObjectTarget { kind: ObjectKind::Text, index }, Restack::Front);
            let after = String::from_utf8_lossy(&page_content_bytes(&doc, 0)).into_owned();
            match moved {
                Ok(_) => assert!(!shows_outside_text(&after), "{content} #{index}: text shown outside BT … ET: {after}"),
                Err(_) => assert_eq!(page_content_bytes(&doc, 0), before, "{content} #{index}: a refused move leaves the page unchanged"),
            }
        }
    }
}

#[test]
fn restacking_an_image_keeps_its_place_in_scoped_and_shared_content() {
    let rects = |doc: &Document| images::page_images(doc, 0).unwrap().into_iter().map(|i| i.rect).collect::<Vec<_>>();
    for content in ["q 200 0 0 100 100 100 cm /Im0 Do Q q 200 0 0 100 300 100 cm /Im0 Do Q", "200 0 0 100 100 100 cm /Im0 Do 1 0 0 1 1 0 cm /Im0 Do"]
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
    let body = |setter: &str| format!("BT /F1 12 Tf ET BT {setter} 72 700 Td (Label) Tj ET q 200 0 0 100 100 100 cm /Fm0 Do Q");
    let mut doc = form_page_with(&body("8 w"));
    let error = restack_object(&mut doc, 0, ObjectTarget { kind: ObjectKind::Text, index: 0 }, Restack::Front).unwrap_err();
    assert!(error.to_string().contains("colour or graphics state"), "{error}");
    let mut control = form_page_with(&body(""));
    assert!(restack_object(&mut control, 0, ObjectTarget { kind: ObjectKind::Text, index: 0 }, Restack::Front).unwrap());
}

/// Text state other than the font is inherited too: character spacing is not reset by `Tf`.
#[test]
fn moving_text_that_sets_character_spacing_for_later_text_is_refused() {
    let mut doc = text_page("BT 20 Tc /F1 12 Tf 72 700 Td (A) Tj ET BT /F1 12 Tf 72 300 Td (BBBB) Tj ET");
    let error = restack_object(&mut doc, 0, ObjectTarget { kind: ObjectKind::Text, index: 0 }, Restack::Front).unwrap_err();
    assert!(error.to_string().contains("colour or graphics state"), "{error}");
}

/// A group sent to the back from a stream it fills entirely stays below an added item that comes
/// after that stream.
#[test]
fn sending_a_group_back_keeps_it_below_a_following_added_item() {
    use pdfcraft_cos::{Dict, Object, Stream};
    let mut doc = image_page_with("q 200 0 0 100 100 100 cm /Im0 Do Q");
    added::add_content(
        &mut doc,
        0,
        &Content::Text(added::AddedText { text: "Added label".into(), rect: [50.0, 300.0, 200.0, 330.0], ..Default::default() }),
    )
    .unwrap();
    // A third stream, after the added item, that is nothing but the second picture.
    let page = pdfcraft_model::pages(&doc)[0].clone();
    let contents = page.dict.get(b"Contents").cloned().unwrap();
    let mut array = match &*doc.resolve(&contents) {
        Object::Array(array) => array.clone(),
        _ => vec![contents],
    };
    array.push(Object::Ref(doc.add(Object::Stream(Stream::flate(Dict::new(), b"q 200 0 0 100 300 100 cm /Im0 Do Q")))));
    doc.update_dict(page.obj, |d| d.set(b"Contents".to_vec(), Object::Array(array))).unwrap();

    let images: Vec<_> = editable_objects(&doc, 0).unwrap().into_iter().filter(|o| o.target.kind == ObjectKind::Image).collect();
    assert_eq!(images.len(), 2);
    assert!(restack_objects(&mut doc, 0, &[images[0].target, images[1].target], Restack::Back).unwrap());
    let doc = reopen(&doc);
    let page = pdfcraft_model::pages(&doc)[0].clone();
    let Object::Array(contents) = &*doc.resolve(page.dict.get(b"Contents").unwrap()) else { panic!("contents are a list") };
    assert_eq!(contents.last(), Some(&Object::Ref(added::list_added(&doc)[0].obj)), "the added item is still painted last");
    assert_eq!(images::page_images(&doc, 0).unwrap().len(), 2);
    assert_eq!(added::list_added(&doc).len(), 1);
}

fn target_of_text(doc: &Document, text: &str) -> ObjectTarget {
    editable_objects(doc, 0).unwrap().into_iter().find(|o| o.text.as_deref() == Some(text)).unwrap().target
}

/// Trailing operands on `Tj` do not set spacing, so they must not create a dependency on a
/// later Form.
#[test]
fn trailing_spacing_operands_on_tj_are_not_replayed_before_a_form() {
    let body = "BT /F1 12 Tf ET BT 5 20 (Label) Tj ET q 200 0 0 100 100 100 cm /Fm0 Do Q";
    let mut doc = form_page_with(body);
    let target = ObjectTarget { kind: ObjectKind::Text, index: 0 };
    assert!(restack_object(&mut doc, 0, target, Restack::Front).unwrap());
}

/// A Form XObject inherits the text state as well: a font or spacing set in a moved paragraph is
/// still a dependency of a later Form.
#[test]
fn moving_text_that_sets_text_state_before_a_form_is_refused() {
    let body = |setter: &str| format!("BT /F1 12 Tf ET BT {setter} 72 700 Td (Label) Tj ET q 200 0 0 100 100 100 cm /Fm0 Do Q");
    let mut doc = form_page_with(&body("20 Tc"));
    let error = restack_object(&mut doc, 0, ObjectTarget { kind: ObjectKind::Text, index: 0 }, Restack::Front).unwrap_err();
    assert!(error.to_string().contains("colour or graphics state"), "{error}");
    let mut control = form_page_with(&body(""));
    assert!(restack_object(&mut control, 0, ObjectTarget { kind: ObjectKind::Text, index: 0 }, Restack::Front).unwrap());
}

/// A Form still depends on the flatness and rendering intent set in a moved paragraph, though
/// neither is a stroke parameter.
#[test]
fn moving_text_that_sets_flatness_before_a_form_is_refused() {
    let body = |setter: &str| format!("BT /F1 12 Tf ET BT {setter} 72 700 Td (Label) Tj ET q 200 0 0 100 100 100 cm /Fm0 Do Q");
    for setter in ["0.5 i", "/Saturation ri"] {
        let mut doc = form_page_with(&body(setter));
        let error = restack_object(&mut doc, 0, ObjectTarget { kind: ObjectKind::Text, index: 0 }, Restack::Front).unwrap_err();
        assert!(error.to_string().contains("colour or graphics state"), "{setter}: {error}");
        let mut control = form_page_with(&body(""));
        assert!(restack_object(&mut control, 0, ObjectTarget { kind: ObjectKind::Text, index: 0 }, Restack::Front).unwrap(), "{setter}");
    }
}

/// The rendering intent governs every colour conversion, not only strokes: a fill after a moved
/// paragraph that set `ri` would be converted differently.
#[test]
fn moving_text_that_sets_the_rendering_intent_for_a_later_fill_is_refused() {
    let mut doc = text_page("BT /Saturation ri /F1 12 Tf 72 700 Td (Label) Tj ET 100 100 20 20 re f");
    let error = restack_object(&mut doc, 0, ObjectTarget { kind: ObjectKind::Text, index: 0 }, Restack::Front).unwrap_err();
    assert!(error.to_string().contains("colour or graphics state"), "{error}");
}

/// An inline image mask paints with the fill colour, as an image-mask XObject does.
#[test]
fn moving_text_that_sets_the_fill_colour_for_an_inline_image_mask_is_refused() {
    let mut doc = text_page("BT 0 0 1 rg /F1 12 Tf 72 700 Td (Label) Tj ET q 20 0 0 20 100 100 cm BI /W 8 /H 1 /IM true /BPC 1 ID A EI Q");
    let target = target_of_text(&doc, "Label");
    let error = restack_object(&mut doc, 0, target, Restack::Front).unwrap_err();
    assert!(error.to_string().contains("colour or graphics state"), "{error}");
}

/// A colour set with `sc` and no `cs` is read in the colour space set earlier: moving the text
/// that set the space would change the later fill.
#[test]
fn moving_text_that_sets_the_colour_space_for_a_later_colour_is_refused() {
    let mut doc = text_page("BT /DeviceRGB cs /F1 12 Tf 72 700 Td (Label) Tj ET 0 0 1 sc 100 100 20 20 re f");
    let before = page_content_bytes(&doc, 0);
    let error = restack_object(&mut doc, 0, ObjectTarget { kind: ObjectKind::Text, index: 0 }, Restack::Front).unwrap_err();
    assert!(error.to_string().contains("colour or graphics state"), "{error}");
    assert_eq!(page_content_bytes(&doc, 0), before);
}

/// An ExtGState sets only its own entries: a later, different one does not undo the opacity a
/// moved paragraph's `gs` set, so later paint still inherits it.
#[test]
fn moving_text_whose_graphics_state_later_paint_still_inherits_is_refused() {
    let mut doc = image_page_with("BT /F1 12 Tf 72 500 Td (Z) Tj ET BT /GSalpha gs /F1 12 Tf 72 700 Td (A) Tj ET /GSblend gs 100 100 20 20 re f");
    let before = page_content_bytes(&doc, 0);
    let target = target_of_text(&doc, "A");
    let error = restack_object(&mut doc, 0, target, Restack::Back).unwrap_err();
    assert!(error.to_string().contains("colour or graphics state"), "{error}");
    assert_eq!(page_content_bytes(&doc, 0), before);
}

/// Applying the same ExtGState again restores everything it sets, so nothing is left to inherit.
#[test]
fn moving_text_whose_graphics_state_is_applied_again_is_allowed() {
    let mut doc =
        image_page_with("BT /F1 12 Tf 72 500 Td (Z) Tj ET BT /GSalpha gs /F1 12 Tf 72 700 Td (A) Tj ET /GSblend gs /GSalpha gs 100 100 20 20 re f");
    let target = target_of_text(&doc, "A");
    assert!(restack_object(&mut doc, 0, target, Restack::Back).unwrap());
}

/// Bring forward crosses one level even when that level can't move itself: the picture goes above
/// the shared text object, not above the next picture too.
#[test]
fn forward_and_backward_cross_one_blocked_level() {
    let content = "q 200 0 0 100 100 100 cm /Im0 Do Q \
                   BT /F1 12 Tf 50 600 Td (One) Tj 0 -200 Td (Two) Tj ET \
                   q 200 0 0 100 300 100 cm /Im0 Do Q";
    let image_at = |doc: &Document, x: f64| {
        let images: Vec<_> = editable_objects(doc, 0).unwrap().into_iter().filter(|o| o.target.kind == ObjectKind::Image).collect();
        images.into_iter().find(|o| (o.rect[0] - x).abs() < 1.0).unwrap().target
    };
    let xs = |doc: &Document| images::page_images(doc, 0).unwrap().iter().map(|i| i.rect[0]).collect::<Vec<_>>();

    let mut doc = image_page_with(content);
    let first = image_at(&doc, 100.0);
    assert!(restack_object(&mut doc, 0, first, Restack::Forward).unwrap());
    let doc = reopen(&doc);
    let order = xs(&doc);
    assert!(order[0] < 200.0 && order[1] > 200.0, "the first picture is still painted below the second: {order:?}");
    let text = String::from_utf8_lossy(&page_content_bytes(&doc, 0)).into_owned();
    assert!(text.find("(Two) Tj").unwrap() < text.find("/Im0 Do").unwrap(), "it moved above the text: {text}");

    let mut doc = image_page_with(content);
    let second = image_at(&doc, 300.0);
    assert!(restack_object(&mut doc, 0, second, Restack::Backward).unwrap());
    let doc = reopen(&doc);
    let order = xs(&doc);
    assert!(order[0] < 200.0 && order[1] > 200.0, "the second picture is still painted above the first: {order:?}");
    let text = String::from_utf8_lossy(&page_content_bytes(&doc, 0)).into_owned();
    assert!(text.rfind("/Im0 Do").unwrap() < text.find("(One) Tj").unwrap(), "it moved below the text: {text}");
}

/// `aw ac string "` sets word and character spacing that later text inherits.
#[test]
fn moving_text_that_sets_spacing_with_the_quote_operator_is_refused() {
    let mut doc = text_page("BT /F1 12 Tf 72 700 Td 5 20 (A) \" ET BT /F1 12 Tf 72 300 Td (BBBB) Tj ET");
    let target = target_of_text(&doc, "A");
    let error = restack_object(&mut doc, 0, target, Restack::Front).unwrap_err();
    assert!(error.to_string().contains("colour or graphics state"), "{error}");
}

/// A paragraph that inherited spacing from `"` keeps it at its new level.
#[test]
fn a_paragraph_keeps_spacing_set_by_the_quote_operator_when_moved() {
    let mut doc = text_page("BT /F1 12 Tf 72 700 Td 5 20 (A) \" ET BT /F1 12 Tf 72 300 Td (BBBB) Tj ET");
    let width = |doc: &Document| {
        let object = editable_objects(doc, 0).unwrap().into_iter().find(|o| o.text.as_deref() == Some("BBBB")).unwrap();
        object.rect[2] - object.rect[0]
    };
    let before = width(&doc);
    let target = target_of_text(&doc, "BBBB");
    assert!(restack_object(&mut doc, 0, target, Restack::Back).unwrap());
    assert!((width(&doc) - before).abs() < 1e-6, "{before} -> {}", width(&doc));
}

/// `TD` sets the leading as well as moving the line: later `T*` lines depend on it.
#[test]
fn moving_text_that_sets_the_leading_with_td_is_refused() {
    let mut doc = text_page("BT /F1 12 Tf 72 700 Td 0 -20 TD (A) Tj ET BT /F1 12 Tf 72 300 Td (B) Tj T* (C) Tj ET");
    let target = target_of_text(&doc, "A");
    let error = restack_object(&mut doc, 0, target, Restack::Front).unwrap_err();
    assert!(error.to_string().contains("colour or graphics state"), "{error}");
}

/// A tiny unscoped translation under a huge CTM is a real page-space shift: the moved picture
/// must be corrected for it, not rounded to "no transform".
#[test]
fn restacking_under_a_huge_scale_keeps_a_tiny_offset() {
    let content = "10000000000.0 0 0 10000000000.0 0 0 cm \
        q 0.00000002 0 0 0.00000001 0.00000001 0.00000001 cm /Im0 Do Q \
        1 0 0 1 0.0000000002 0 cm \
        q 0.00000002 0 0 0.00000001 0.00000003 0.00000001 cm /Im0 Do Q";
    let mut doc = image_page_with(content);
    let sorted = |d: &Document| {
        let mut rects: Vec<_> = images::page_images(d, 0).unwrap().into_iter().map(|i| i.rect).collect();
        rects.sort_by(|a, b| a[0].total_cmp(&b[0]));
        rects
    };
    let before = sorted(&doc);
    assert!(restack_object(&mut doc, 0, ObjectTarget { kind: ObjectKind::Image, index: 0 }, Restack::Front).unwrap());
    let after = sorted(&reopen(&doc));
    assert_eq!(after.len(), 2, "both pictures must survive the rewrite: {before:?} -> {after:?}");
    assert_eq!(before.len(), 2);
    for (a, b) in after.iter().zip(&before) {
        assert!(a.iter().zip(b).all(|(x, y)| (x - y).abs() < 0.5), "{before:?} -> {after:?}");
    }
}

/// A page like [`image_page_with`] whose resources also name a soft-mask state, `/GSm`.
fn soft_mask_page_with(content: &str) -> Document {
    let mut doc = image_page_with(content);
    let page = pdfcraft_model::pages(&doc).remove(0);
    let mut form = Dict::new();
    form.set(b"Type".to_vec(), Object::name("XObject"));
    form.set(b"Subtype".to_vec(), Object::name("Form"));
    form.set(b"BBox".to_vec(), Object::Array(vec![Object::Int(0), Object::Int(0), Object::Int(612), Object::Int(792)]));
    let mask_form = doc.add(Object::Stream(Stream::flate(form, b"1 g 0 0 612 792 re f")));
    let mut mask = Dict::new();
    mask.set(b"S".to_vec(), Object::name("Luminosity"));
    mask.set(b"G".to_vec(), Object::Ref(mask_form));
    let mut state = Dict::new();
    state.set(b"Type".to_vec(), Object::name("ExtGState"));
    state.set(b"SMask".to_vec(), Object::Dict(mask));
    let mut resources = page.dict.get(b"Resources").and_then(|r| doc.resolve(r).as_dict().cloned()).unwrap();
    let mut states = resources.get(b"ExtGState").and_then(|r| doc.resolve(r).as_dict().cloned()).unwrap();
    states.set(b"GSm".to_vec(), Object::Dict(state));
    resources.set(b"ExtGState".to_vec(), Object::Dict(states));
    doc.update_dict(page.obj, |d| d.set(b"Resources".to_vec(), Object::Dict(resources))).unwrap();
    doc
}

/// The transform in force at each `gs` of `/GSm`, over the page's `q`, `Q` and `cm`.
fn transforms_at_soft_masks(doc: &Document) -> Vec<[f64; 6]> {
    let mut stack = Vec::new();
    let mut ctm = pdfcraft_content::Matrix::IDENTITY;
    let mut found = Vec::new();
    for op in pdfcraft_content::parse(&page_content_bytes(doc, 0)).ops {
        match op.op.as_slice() {
            b"q" => stack.push(ctm),
            b"Q" => ctm = stack.pop().unwrap_or(pdfcraft_content::Matrix::IDENTITY),
            b"cm" => ctm = pdfcraft_content::Matrix(op.nums::<6>().unwrap()).then(&ctm),
            b"gs" if op.operands.first().and_then(Object::as_name) == Some(b"GSm") => found.push(ctm.0),
            _ => {}
        }
    }
    found
}

/// A soft mask is placed by the transform in force at its `gs`, not the one at the picture: a
/// moved picture's inherited mask must be replayed where it was set.
#[test]
fn a_soft_mask_is_replayed_at_the_transform_that_set_it() {
    let mut doc = soft_mask_page_with("q 1 0 0 1 100 0 cm /GSm gs q 200 0 0 100 0 100 cm /Im0 Do Q q 200 0 0 100 0 300 cm /Im0 Do Q Q");
    assert_eq!(transforms_at_soft_masks(&doc).len(), 1);
    assert!(restack_object(&mut doc, 0, ObjectTarget { kind: ObjectKind::Image, index: 0 }, Restack::Front).unwrap());
    let found = transforms_at_soft_masks(&reopen(&doc));
    assert!(found.len() >= 2, "the mask is replayed for the moved picture: {found:?}");
    for ctm in found {
        assert!(ctm.iter().zip([1.0, 0.0, 0.0, 1.0, 100.0, 0.0]).all(|(a, b)| (a - b).abs() < 1e-9), "{ctm:?}");
    }
}

/// The deepest `q` nesting of the page's content.
fn max_q_depth(content: &[u8]) -> usize {
    let (mut depth, mut deepest) = (0usize, 0usize);
    for op in pdfcraft_content::parse(content).ops {
        match op.op.as_slice() {
            b"q" => {
                depth += 1;
                deepest = deepest.max(depth);
            }
            b"Q" => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    deepest
}

/// A picture in its own scope, moved between places with the same inherited state, moves as it
/// is: raising and lowering it again must not nest a new `q … Q` each time.
#[test]
fn raising_and_lowering_a_scoped_picture_does_not_nest_wrappers() {
    let mut doc = image_page_with("q 200 0 0 100 100 100 cm /Im0 Do Q q 200 0 0 100 300 100 cm /Im0 Do Q");
    let before_depth = max_q_depth(&page_content_bytes(&doc, 0));
    let rects = images::page_images(&doc, 0).unwrap().into_iter().map(|i| i.rect).collect::<Vec<_>>();
    assert!(restack_object(&mut doc, 0, ObjectTarget { kind: ObjectKind::Image, index: 0 }, Restack::Forward).unwrap());
    assert!(restack_object(&mut doc, 0, ObjectTarget { kind: ObjectKind::Image, index: 1 }, Restack::Backward).unwrap());
    let doc = reopen(&doc);
    assert!(max_q_depth(&page_content_bytes(&doc, 0)) <= before_depth, "a wrapper was nested");
    assert_eq!(images::page_images(&doc, 0).unwrap().into_iter().map(|i| i.rect).collect::<Vec<_>>(), rects, "same place, same order");
}

/// A group moved together can include a text object that sets the colour its other member
/// inherits: that member still needs its restated state, so it keeps its wrapper.
#[test]
fn a_group_with_text_keeps_the_colour_its_member_inherited() {
    let content = "BT 0 0 1 rg /F1 12 Tf 50 600 Td (Blue) Tj ET q BT /F1 12 Tf 50 500 Td (Inherits) Tj ET Q q 200 0 0 100 300 100 cm /Im0 Do Q";
    let mut doc = image_page_with(content);
    let colour = |doc: &Document| text::text_lines(doc, 0).unwrap().into_iter().find(|l| l.text == "Inherits").unwrap().color;
    let before = colour(&doc);
    let targets = [target_of_text(&doc, "Blue"), target_of_text(&doc, "Inherits")];
    assert!(restack_objects(&mut doc, 0, &targets, Restack::Front).unwrap());
    assert_eq!(colour(&reopen(&doc)), before);
}

/// Text drawn in a clipping mode clips the paint after it in the same saved state: moving the
/// paragraph alone would take that clip away from the picture (it would flood its rectangle).
#[test]
fn moving_text_that_clips_later_paint_is_refused() {
    let mut doc =
        image_page_with("q BT 4 Tr /F1 12 Tf 50 600 Td (Clip) Tj ET q 200 0 0 100 40 560 cm /Im0 Do Q Q q 200 0 0 100 300 100 cm /Im0 Do Q");
    let before = page_content_bytes(&doc, 0);
    let target = target_of_text(&doc, "Clip");
    let error = restack_object(&mut doc, 0, target, Restack::Front).unwrap_err();
    assert!(error.to_string().contains("colour or graphics state"), "{error}");
    assert_eq!(page_content_bytes(&doc, 0), before);
}

/// The same paragraph in its own `q … Q` keeps its clip to itself and still moves.
#[test]
fn moving_clipping_text_in_its_own_scope_is_allowed() {
    let mut doc = image_page_with("q BT 4 Tr /F1 12 Tf 50 600 Td (Clip) Tj ET Q q 200 0 0 100 40 560 cm /Im0 Do Q");
    let target = target_of_text(&doc, "Clip");
    assert!(restack_object(&mut doc, 0, target, Restack::Front).unwrap());
}

/// The next level up is drawn inside a marked sequence shared with another picture: one level
/// would cross both, so the move is refused and the page is left alone.
#[test]
fn forward_refuses_to_cross_a_shared_marked_sequence() {
    let mut doc =
        image_page_with("q 200 0 0 100 100 100 cm /Im0 Do Q /Span BMC q 200 0 0 100 300 100 cm /Im0 Do Q q 200 0 0 100 100 300 cm /Im0 Do Q EMC");
    let before = page_content_bytes(&doc, 0);
    let error = restack_object(&mut doc, 0, ObjectTarget { kind: ObjectKind::Image, index: 0 }, Restack::Forward).unwrap_err();
    assert!(error.to_string().contains("can't move just one level"), "{error}");
    assert_eq!(page_content_bytes(&doc, 0), before);
}

#[test]
fn backward_refuses_to_cross_a_shared_marked_sequence() {
    let mut doc =
        image_page_with("/Span BMC q 200 0 0 100 100 100 cm /Im0 Do Q q 200 0 0 100 300 100 cm /Im0 Do Q EMC q 200 0 0 100 100 300 cm /Im0 Do Q");
    let before = page_content_bytes(&doc, 0);
    let error = restack_object(&mut doc, 0, ObjectTarget { kind: ObjectKind::Image, index: 2 }, Restack::Backward).unwrap_err();
    assert!(error.to_string().contains("can't move just one level"), "{error}");
    assert_eq!(page_content_bytes(&doc, 0), before);
}

/// Two pictures in one box can't be told apart by what they look like: the mapping a restack
/// reports says which one the moved picture became, and it is what the restack did.
#[test]
fn a_restack_reports_where_a_picture_that_looks_like_another_went() {
    let image = |index| ObjectTarget { kind: ObjectKind::Image, index };
    let doc = image_page_with("q 200 0 0 100 100 100 cm /Im0 Do Q q 200 0 0 100 100 100 cm /Im0 Do Q q 200 0 0 100 100 400 cm /Im0 Do Q");
    let before = editable_objects(&doc, 0).unwrap();
    assert_eq!(before.iter().filter(|o| o.rect == before[0].rect).count(), 2, "the first two pictures look alike");
    let mapping = |targets: &[ObjectTarget], direction| restack_objects_mapped(&mut doc.clone(), 0, targets, direction).unwrap().1;
    assert_eq!(mapping(&[image(0)], Restack::Forward), [(image(0), image(1))]);
    assert_eq!(mapping(&[image(1)], Restack::Backward), [(image(1), image(0))]);
    assert_eq!(mapping(&[image(0)], Restack::Front), [(image(0), image(2))]);
    assert_eq!(mapping(&[image(1), image(2)], Restack::Back), [(image(1), image(0)), (image(2), image(1))]);
    assert!(mapping(&[image(2)], Restack::Front).is_empty(), "nothing moved");
    // The document that was restacked is the one the mapping describes: the moved picture is
    // the one at the target the mapping names.
    let mut moved = doc.clone();
    let (changed, pairs) = restack_objects_mapped(&mut moved, 0, &[image(2)], Restack::Back).unwrap();
    assert!(changed);
    let after = editable_objects(&moved, 0).unwrap();
    let to = pairs[0].1;
    let at = |objects: &[EditableObject], t| objects.iter().find(|o| o.target == t).unwrap().rect;
    assert_eq!(at(&after, to), at(&before, image(2)));
}

/// The current path is not restored by `Q`: a path built in the picture's scope and filled after it
/// would lose its rectangle if the scope moved.
#[test]
fn moving_a_scope_whose_path_is_painted_after_it_is_refused() {
    let mut doc = image_page_with("1 0 0 rg q 200 0 0 100 100 100 cm /Im0 Do 0 0 1 1 re Q f q 200 0 0 100 300 100 cm /Im0 Do Q");
    assert_eq!(images::page_images(&doc, 0).unwrap().len(), 2);
    let before = page_content_bytes(&doc, 0);
    let error = restack_object(&mut doc, 0, ObjectTarget { kind: ObjectKind::Image, index: 0 }, Restack::Front).unwrap_err();
    assert!(error.to_string().contains("separate a path"), "{error}");
    assert_eq!(page_content_bytes(&doc, 0), before);
}

/// A clip closed inside the picture's own scope goes with it.
#[test]
fn a_scope_with_its_own_closed_clip_still_moves() {
    let mut doc = image_page_with("q 0 0 300 300 re W n 200 0 0 100 100 100 cm /Im0 Do Q 1 0 0 rg 0 0 10 10 re f q 200 0 0 100 300 100 cm /Im0 Do Q");
    assert!(restack_object(&mut doc, 0, ObjectTarget { kind: ObjectKind::Image, index: 0 }, Restack::Front).unwrap());
}

/// Moving a paragraph can let the two around it join into one: the restack still says where it went.
#[test]
fn a_restack_maps_the_moved_paragraph_when_the_others_join() {
    let mut doc = text_page("BT /F1 12 Tf 72 700 Td (First) Tj ET BT /F1 12 Tf 400 500 Td (Moved) Tj ET BT /F1 12 Tf 72 682 Td (Second) Tj ET");
    let texts = |doc: &Document| editable_objects(doc, 0).unwrap().into_iter().filter(|o| o.target.kind == ObjectKind::Text).collect::<Vec<_>>();
    assert_eq!(texts(&doc).len(), 3);
    let moved = target_of_text(&doc, "Moved");
    let (changed, pairs) = restack_objects_mapped(&mut doc, 0, &[moved], Restack::Front).unwrap();
    assert!(changed);
    assert_eq!(texts(&doc).len(), 2, "First and Second now form one paragraph");
    let text = ObjectTarget { kind: ObjectKind::Text, index: 1 };
    assert_eq!(pairs, [(moved, text)]);
    assert_eq!(texts(&doc).iter().find(|o| o.target == text).and_then(|o| o.text.clone()).as_deref(), Some("Moved"));
}

/// Moving a paragraph that selects its own font above another one is allowed: only the
/// destination's inherited font would otherwise replace it.
#[test]
fn moving_text_that_selects_its_own_font_above_another_paragraph_succeeds() {
    let mut doc = text_page("BT /F1 12 Tf 72 700 Td (A) Tj ET BT /F1 12 Tf 72 300 Td (B) Tj ET");
    let a = target_of_text(&doc, "A");
    assert!(restack_object(&mut doc, 0, a, Restack::Front).unwrap());
    let content = String::from_utf8_lossy(&page_content_bytes(&doc, 0)).into_owned();
    assert!(content.find("(B) Tj").unwrap() < content.find("(A) Tj").unwrap(), "{content}");
}

/// A Form that selects its font through an ExtGState `/Font` entry can move above a paragraph
/// that leaves a font selected; the font is not genuinely unset.
#[test]
fn moving_a_form_that_selects_its_font_through_an_extgstate_succeeds() {
    let mut doc = form_page_with_form("q 200 0 0 100 100 100 cm /GSfont gs /Fm0 Do Q BT /F1 12 Tf 72 300 Td (B) Tj ET", "BT 0 0 Td (Label) Tj ET");
    let page = pdfcraft_model::pages(&doc).remove(0);
    let mut resources = page.dict.get(b"Resources").and_then(|r| doc.resolve(r).as_dict().cloned()).unwrap();
    let mut ext = Dict::new();
    ext.set(
        b"GSfont".to_vec(),
        Object::Dict(Dict::from_iter([(b"Font".to_vec(), Object::Array(vec![Object::Ref(pdfcraft_cos::ObjRef::new(5, 0)), Object::Int(12)]))])),
    );
    resources.set(b"ExtGState".to_vec(), Object::Dict(ext));
    doc.update_dict(page.obj, |d| {
        d.set(b"Resources".to_vec(), Object::Dict(resources));
    })
    .unwrap();
    let form = ObjectTarget { kind: ObjectKind::Image, index: 0 };
    assert!(restack_object(&mut doc, 0, form, Restack::Front).unwrap());
    let content = String::from_utf8_lossy(&page_content_bytes(&doc, 0)).into_owned();
    assert!(content.find("(B) Tj").unwrap() < content.find("/Fm0 Do").unwrap(), "{content}");
}

/// A Form that shows text without selecting a font still depends on the frame font, so moving
/// it above a paragraph that leaves a font selected is refused.
#[test]
fn moving_a_form_that_inherits_its_font_above_a_paragraph_is_refused() {
    let mut doc = form_page_with_form("q 200 0 0 100 100 100 cm /Fm0 Do Q BT /F1 12 Tf 72 300 Td (B) Tj ET", "BT 0 0 Td (Label) Tj ET");
    let form = ObjectTarget { kind: ObjectKind::Image, index: 0 };
    let error = restack_object(&mut doc, 0, form, Restack::Front).unwrap_err();
    assert!(error.to_string().contains("draws text with no font selected"), "{error}");
}

/// A replay wrapper opener hidden by a previous stream's comment is not a removable pair: its
/// closing `Q` would otherwise close an older scope around retained content.
#[test]
fn a_commented_out_wrapper_opener_is_not_removed() {
    let mut doc = text_page("");
    added::add_content(
        &mut doc,
        0,
        &Content::Text(added::AddedText { text: "Added label".into(), rect: [50.0, 300.0, 200.0, 330.0], ..Default::default() }),
    )
    .unwrap();
    let added_obj = added::list_added(&doc)[0].obj;
    let page = pdfcraft_model::pages(&doc).remove(0);
    let wrapper = |doc: &mut Document, bytes: &[u8]| {
        let mut dict = Dict::new();
        dict.set(b"PCWrap".to_vec(), Object::Bool(true));
        dict.set(b"PCOwner".to_vec(), Object::Ref(added_obj));
        dict.set(b"PCOccurrence".to_vec(), Object::Int(0));
        doc.add(Object::Stream(Stream::flate(dict, bytes)))
    };
    let retained = doc.add(Object::Stream(Stream::flate(Dict::new(), b"q 2 0 0 2 0 0 cm 0 0 10 10 re f % note")));
    let opening = wrapper(&mut doc, b"q\n");
    let closing = wrapper(&mut doc, b"Q");
    let after = doc.add(Object::Stream(Stream::flate(Dict::new(), b"0 0 100 100 re f")));
    doc.update_dict(page.obj, |d| {
        d.set(
            b"Contents".to_vec(),
            Object::Array(vec![Object::Ref(retained), Object::Ref(opening), Object::Ref(added_obj), Object::Ref(closing), Object::Ref(after)]),
        )
    })
    .unwrap();
    let target = editable_objects(&doc, 0).unwrap().into_iter().find(|o| o.target.kind == ObjectKind::Added).unwrap().target;
    restack_object(&mut doc, 0, target, Restack::Front).unwrap();
    let doc = reopen(&doc);
    let page = pdfcraft_model::pages(&doc).remove(0);
    let Object::Array(contents) = &*doc.resolve(page.dict.get(b"Contents").unwrap()) else { panic!("contents are a list") };
    assert!(contents.iter().any(|e| e.as_ref() == Some(opening)), "the hidden opener wrapper was removed");
    assert!(contents.iter().any(|e| e.as_ref() == Some(closing)), "the closing wrapper that restores retained content was removed");
}

/// Deleting an added item leaves wrappers whose opener is hidden by a previous stream's comment.
#[test]
fn deleting_an_added_item_keeps_a_commented_out_wrapper_pair() {
    let mut doc = text_page("");
    added::add_content(
        &mut doc,
        0,
        &Content::Text(added::AddedText { text: "Added label".into(), rect: [50.0, 300.0, 200.0, 330.0], ..Default::default() }),
    )
    .unwrap();
    let added_obj = added::list_added(&doc)[0].obj;
    let page = pdfcraft_model::pages(&doc).remove(0);
    let wrapper = |doc: &mut Document, bytes: &[u8]| {
        let mut dict = Dict::new();
        dict.set(b"PCWrap".to_vec(), Object::Bool(true));
        dict.set(b"PCOwner".to_vec(), Object::Ref(added_obj));
        dict.set(b"PCOccurrence".to_vec(), Object::Int(0));
        doc.add(Object::Stream(Stream::flate(dict, bytes)))
    };
    let retained = doc.add(Object::Stream(Stream::flate(Dict::new(), b"q 2 0 0 2 0 0 cm 0 0 10 10 re f % note")));
    let opening = wrapper(&mut doc, b"q\n");
    let closing = wrapper(&mut doc, b"Q");
    doc.update_dict(page.obj, |d| {
        d.set(b"Contents".to_vec(), Object::Array(vec![Object::Ref(retained), Object::Ref(opening), Object::Ref(added_obj), Object::Ref(closing)]))
    })
    .unwrap();
    added::delete_content(&mut doc, 0, 0).unwrap();
    let doc = reopen(&doc);
    let page = pdfcraft_model::pages(&doc).remove(0);
    let Object::Array(contents) = &*doc.resolve(page.dict.get(b"Contents").unwrap()) else { panic!("contents are a list") };
    assert!(contents.iter().any(|e| e.as_ref() == Some(opening)), "the hidden opener wrapper was removed");
    assert!(contents.iter().any(|e| e.as_ref() == Some(closing)), "the closing wrapper was removed");
}

/// A delete that can't read the page up to the item's replay wrappers is refused whole, rather
/// than leaving the wrappers owned by an item the page no longer lists.
#[test]
fn deleting_an_added_item_is_refused_when_its_wrapper_prefix_cannot_be_read() {
    let mut doc = text_page("");
    added::add_content(
        &mut doc,
        0,
        &Content::Text(added::AddedText { text: "Added label".into(), rect: [50.0, 300.0, 200.0, 330.0], ..Default::default() }),
    )
    .unwrap();
    let added_obj = added::list_added(&doc)[0].obj;
    let page = pdfcraft_model::pages(&doc).remove(0);
    let wrapper = |doc: &mut Document, bytes: &[u8]| {
        let mut dict = Dict::new();
        dict.set(b"PCWrap".to_vec(), Object::Bool(true));
        dict.set(b"PCOwner".to_vec(), Object::Ref(added_obj));
        dict.set(b"PCOccurrence".to_vec(), Object::Int(0));
        doc.add(Object::Stream(Stream::flate(dict, bytes)))
    };
    let oversized = doc.add(Object::Stream(Stream::flate(Dict::new(), &vec![b' '; pdfcraft_cos::MAX_PAGE_DECODED + 1])));
    let opening = wrapper(&mut doc, b"q\n");
    let closing = wrapper(&mut doc, b"Q");
    let list = [oversized, opening, added_obj, closing].map(Object::Ref).to_vec();
    doc.update_dict(page.obj, |d| d.set(b"Contents".to_vec(), Object::Array(list))).unwrap();
    let before = (*doc.get(page.obj)).clone();
    assert!(added::delete_content(&mut doc, 0, 0).is_err());
    assert_eq!((*doc.get(page.obj)).clone(), before);
    assert_eq!(added::list_added(&doc).len(), 1);
}

/// A nonnumeric `/LW` in an ExtGState does not count as resetting the inherited line width.
#[test]
fn an_invalid_extgstate_line_width_does_not_clear_a_dependency() {
    let mut doc = text_page("/GSbad gs BT 8 w /F1 12 Tf 72 700 Td (Label) Tj ET /GSbad gs 100 100 m 200 100 l S");
    let page = pdfcraft_model::pages(&doc).remove(0);
    let mut resources = page.dict.get(b"Resources").map(|r| doc.resolve(r)).and_then(|r| r.as_dict().cloned()).unwrap_or_default();
    let mut state = Dict::new();
    state.set(b"LW".to_vec(), Object::Name(b"bad".to_vec()));
    resources.set(b"ExtGState".to_vec(), Object::Dict(Dict::from_iter([(b"GSbad".to_vec(), Object::Dict(state))])));
    doc.update_dict(page.obj, |d| d.set(b"Resources".to_vec(), Object::Dict(resources))).unwrap();
    let target = target_of_text(&doc, "Label");
    assert!(restack_object(&mut doc, 0, target, Restack::Front).is_err(), "the retained stroke still depends on the moved line width");
}

#[test]
fn a_selected_vector_graphic_restacks_in_all_four_directions() {
    // Three squares over one another; the listed graphic in the middle moves every way.
    let content = "q 1 0 0 rg 100 100 60 60 re f Q q 0 1 0 rg 120 120 60 60 re f Q q 0 0 1 rg 140 140 60 60 re f Q";
    let order = |doc: &Document| crate::graphics::page_graphics(doc, 0).unwrap().iter().map(|g| g.rect[0] as i32).collect::<Vec<_>>();
    for (direction, expected) in [
        (Restack::Front, [100, 140, 120]),
        (Restack::Forward, [100, 140, 120]),
        (Restack::Backward, [120, 100, 140]),
        (Restack::Back, [120, 100, 140]),
    ] {
        let mut doc = text_page(content);
        let moved = restack_objects(&mut doc, 0, &[ObjectTarget { kind: ObjectKind::Graphic, index: 1 }], direction);
        assert_eq!(moved.map_err(|e| e.to_string()), Ok(true), "{direction:?}");
        assert_eq!(order(&doc), expected, "{direction:?}");
    }
}

/// Graphic indexes count what the viewer's layers show: restacking must count the same way.
#[test]
fn a_restack_counts_graphics_with_the_viewers_layer_overrides() {
    let content = "/OC /L1 BDC q 1 0 0 rg 100 100 60 60 re f Q EMC q 0 1 0 rg 120 120 60 60 re f Q q 0 0 1 rg 140 140 60 60 re f Q";
    let mut doc = crate::tests::row_state_page(content);
    let layers = [(ObjRef::new(5, 0), true)];
    let order =
        |doc: &Document| crate::graphics::page_graphics_with_layers(doc, 0, &layers).unwrap().iter().map(|g| g.rect[0] as i32).collect::<Vec<_>>();
    assert_eq!(order(&doc), [100, 120, 140], "the layer shown by the viewer is listed");
    let target = [ObjectTarget { kind: ObjectKind::Graphic, index: 1 }];
    let moved = restack_objects_with_layers(&mut doc, 0, &target, Restack::Front, &layers);
    assert_eq!(moved.map_err(|e| e.to_string()), Ok(true));
    assert_eq!(order(&doc), [100, 140, 120]);
}
