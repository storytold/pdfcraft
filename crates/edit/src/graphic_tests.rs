//! Regression tests for the review of restacking, vector graphics edits and reflow.

use super::*;

/// The operators of a page's streams, joined as a renderer joins them.
fn page_ops(doc: &Document) -> Vec<pdfcraft_content::Op> {
    pdfcraft_content::parse(streams(doc, 0).join(" ").as_bytes()).ops
}

fn graphic(index: usize) -> ObjectTarget {
    ObjectTarget { kind: ObjectKind::Graphic, index }
}

fn bytes(doc: &Document) -> Vec<u8> {
    write_full(doc, &SaveOptions::default()).unwrap()
}

/// The depth of `q` nesting before operator `at`.
fn depth_before(ops: &[pdfcraft_content::Op], at: usize) -> usize {
    ops.iter().take(at).fold(0usize, |d, op| {
        if op.is("q") {
            d + 1
        } else if op.is("Q") {
            d.saturating_sub(1)
        } else {
            d
        }
    })
}

fn final_depth(ops: &[pdfcraft_content::Op]) -> usize {
    depth_before(ops, ops.len())
}

/// A scope ends where the run before it ended: its transform must not leak into the caption.
#[test]
fn moving_a_path_and_a_scope_together_leaves_the_caption() {
    let mut doc = text_page("BT /F1 12 Tf 50 600 Td (Head) Tj ET 0 0 10 10 re f q 20 0 10 10 re f Q BT /F1 12 Tf 50 300 Td (Caption) Tj ET");
    let lines = |d: &Document| text::text_lines(d, 0).unwrap().into_iter().map(|l| (l.text, l.rect)).collect::<Vec<_>>();
    let before = lines(&doc);
    let all: Vec<_> = editable_objects(&doc, 0).unwrap().into_iter().filter(|o| o.target.kind == ObjectKind::Graphic).map(|o| o.target).collect();
    assert_eq!(all.len(), 2);
    move_objects(&mut doc, 0, &all, [15.0, 0.0]).unwrap();
    let doc = reopen(&doc);
    let after = lines(&doc);
    assert_eq!(before.len(), after.len(), "every caption line survives: {before:?} -> {after:?}");
    for ((text, rect), (text2, rect2)) in before.iter().zip(after) {
        assert_eq!(*text, text2);
        assert!(close(*rect, rect2), "{text} moved: {rect:?} -> {rect2:?}");
    }
    let graphics = page_graphics(&doc, 0).unwrap();
    assert!(close(graphics[0].rect, [15.0, 0.0, 25.0, 10.0]) && close(graphics[1].rect, [35.0, 0.0, 45.0, 10.0]), "{graphics:?}");
}

/// A scope that ends the stream is closed again, and repeated nudges don't nest deeper.
#[test]
fn moving_a_scope_at_the_end_of_the_content_stays_balanced_and_flat() {
    let mut doc = text_page("BT /F1 12 Tf 50 600 Td (Keep) Tj ET q 0 0 10 10 re f Q");
    move_objects(&mut doc, 0, &[graphic(0)], [5.0, 0.0]).unwrap();
    let ops = page_ops(&doc);
    assert_eq!(final_depth(&ops), 0, "the wrapper's q has no Q");
    assert_eq!(ops.iter().filter(|op| op.is("q")).count(), ops.iter().filter(|op| op.is("Q")).count());
    resize_graphic(&mut doc, 0, 0, [10.0, 0.0, 40.0, 30.0]).unwrap();
    let ops = page_ops(&doc);
    assert_eq!(ops.iter().filter(|op| op.is("q")).count(), ops.iter().filter(|op| op.is("Q")).count());
    let after_two = q_depth(&doc);
    for _ in 0..2_000 {
        move_objects(&mut doc, 0, &[graphic(0)], [0.1, 0.0]).unwrap();
    }
    assert_eq!(q_depth(&doc), after_two, "each nudge nested one more scope");
    let rect = page_graphics(&doc, 0).unwrap()[0].rect;
    assert!((rect[0] - 210.0).abs() < 0.5 && (rect[2] - 240.0).abs() < 0.5, "{rect:?}");
}

/// A path that ends the stream gets its closing `cm` too.
#[test]
fn moving_a_path_at_the_end_of_the_content_closes_its_transform() {
    let mut doc = text_page("BT /F1 12 Tf 50 600 Td (Keep) Tj ET 0 0 10 10 re f");
    move_objects(&mut doc, 0, &[graphic(0)], [5.0, 0.0]).unwrap();
    let cms: Vec<_> = page_ops(&doc).into_iter().filter(|op| op.is("cm")).collect();
    assert_eq!(cms.len(), 2, "{cms:?}");
    let product = cms.iter().fold(pdfcraft_content::Matrix::IDENTITY, |m, op| pdfcraft_content::Matrix(op.nums::<6>().unwrap()).then(&m));
    assert!(close(product.0[..4].try_into().unwrap(), [1.0, 0.0, 0.0, 1.0]) && product.0[4].abs() < 1e-9, "the change leaks: {product:?}");
}

/// Artwork that can't be listed does not take the text and images with it.
#[test]
fn too_many_graphics_leave_the_text_selectable() {
    let content = format!("BT /F1 12 Tf 50 600 Td (Keep) Tj ET {}", "q 0 0 1 1 re f Q ".repeat(12_000));
    let doc = text_page(&content);
    let inventory = object_inventory(&doc, 0).unwrap();
    assert!(inventory.graphics_omitted);
    assert!(inventory.objects.iter().any(|o| o.text.as_deref() == Some("Keep")));
    assert!(inventory.objects.iter().all(|o| o.target.kind != ObjectKind::Graphic));
    assert!(!object_inventory(&text_page("q 0 0 10 10 re f Q"), 0).unwrap().graphics_omitted);
}

/// The parser reads an inline image as one operator: what follows it is still scanned.
#[test]
fn an_icon_after_an_inline_image_is_listed() {
    let doc = text_page("q 10 0 0 10 100 100 cm BI /W 1 /H 1 /CS /G /BPC 8 ID \u{1} EI Q q 300 300 20 20 re f Q");
    let graphics = page_graphics(&doc, 0).unwrap();
    assert_eq!(graphics.len(), 1, "{graphics:?}");
    assert!(close(graphics[0].rect, [300.0, 300.0, 320.0, 320.0]));
}

/// A stroked graphic is resized by its coordinates, so the line keeps its width and dashes.
#[test]
fn resizing_a_stroked_graphic_keeps_its_line_width() {
    let mut doc = text_page("q 4 w [3] 0 d 0 0 1 RG 100 100 50 20 re S Q");
    resize_graphic(&mut doc, 0, 0, [98.0, 98.0, 202.0, 122.0]).unwrap();
    let doc = reopen(&doc);
    let ops = page_ops(&doc);
    assert!(!ops.iter().any(|op| op.is("cm")), "a cm would scale the line: {ops:?}");
    assert!(ops.iter().any(|op| op.is("w") && op.operands.first().and_then(Object::as_f64) == Some(4.0)));
    let xs: Vec<f64> = ops.iter().filter(|op| op.is("m") || op.is("l")).filter_map(|op| op.operands.first().and_then(Object::as_f64)).collect();
    assert!(xs.iter().any(|x| (x - 200.0).abs() < 1e-6) && xs.iter().all(|x| (100.0..=200.0).contains(x)), "{xs:?}");
    // The requested box is the outer one: the path is inset by the stroke's reach (half of `4 w`).
    assert!(close(page_graphics(&doc, 0).unwrap()[0].rect, [98.0, 98.0, 202.0, 122.0]));

    // A clip of its own can't follow a rewritten path: refused.
    let mut doc = text_page("q 10 10 200 200 re W n 5 w 20 20 50 50 re S Q");
    let before = bytes(&doc);
    assert!(resize_graphic(&mut doc, 0, 0, [20.0, 20.0, 120.0, 90.0]).is_err());
    assert_eq!(bytes(&doc), before);
}

/// A resize fits every path's own stroke reach: after the rewrite the fill becomes the outermost
/// path on one edge, and its lack of reach must not keep the old stroke's inset.
#[test]
fn resizing_a_group_fits_each_paths_own_stroke_reach() {
    let mut doc = text_page("q 100 100 100 20 re f 40 w 160 100 30 20 re S Q");
    assert!(close(page_graphics(&doc, 0).unwrap()[0].rect, [100.0, 80.0, 210.0, 140.0]));
    resize_graphic(&mut doc, 0, 0, [100.0, 80.0, 310.0, 140.0]).unwrap();
    let doc = reopen(&doc);
    let after = page_graphics(&doc, 0).unwrap();
    assert_eq!(after.len(), 1, "{after:?}");
    assert!(close(after[0].rect, [100.0, 80.0, 310.0, 140.0]), "{:?}", after[0].rect);
}

/// A requested box narrower than the stroke's own reach cannot carry a visible path: it is
/// refused instead of committing a near-zero scale.
#[test]
fn a_resize_below_the_stroke_reach_is_refused() {
    let mut doc = text_page("q 4 w 0 100 10 10 re S Q");
    let before = bytes(&doc);
    assert!(resize_graphic(&mut doc, 0, 0, [-2.0, 98.0, 1.98, 112.0]).is_err());
    assert_eq!(bytes(&doc), before);
    resize_graphic(&mut doc, 0, 0, [-2.0, 98.0, 2.1, 112.0]).unwrap();
    let doc = reopen(&doc);
    // The listed box is clipped to the page, so the part left of x = 0 is not visible.
    assert!(close(page_graphics(&doc, 0).unwrap()[0].rect, [0.0, 98.0, 2.1, 112.0]));
}

/// A very small path can still be grown with a scale below the coordinate bound: the search
/// bracket is clamped rather than overshooting the bound.
#[test]
fn a_tiny_stroked_path_can_grow_up_to_the_coordinate_limit() {
    let mut doc = text_page("q 0 w 0 0 0.0000000001 0.0000000001 re S Q");
    resize_graphic(&mut doc, 0, 0, [100.0, 100.0, 180.0, 180.0]).unwrap();
    let doc = reopen(&doc);
    assert!(close(page_graphics(&doc, 0).unwrap()[0].rect, [100.0, 100.0, 180.0, 180.0]));
}

/// A clip shared with later content stays where it is when the icon in it moves.
#[test]
fn moving_an_icon_keeps_a_clip_shared_with_a_badge() {
    let mut doc = text_page("q 10 10 20 20 re W n q 10 10 20 20 re f Q 12 12 5 5 re f BT /F1 12 Tf 50 600 Td (x) Tj ET Q");
    let icon = page_graphics(&doc, 0).unwrap().iter().position(|g| g.rect[2] - g.rect[0] > 15.0).unwrap();
    move_objects(&mut doc, 0, &[graphic(icon)], [100.0, 0.0]).unwrap();
    let content = String::from_utf8_lossy(&page_content_bytes(&doc, 0)).into_owned();
    assert!(content.contains("q 10 10 20 20 re W n"), "the shared clip was rewritten: {content}");
}

/// The separate fill operators of one icon (Chrome prints each bar of a menu icon as its own
/// path) group into one graphic when a pure-graphics `q … Q` holds them, and deleting it takes
/// the whole scope with its saved state while the text and other artwork stay.
#[test]
fn vector_icons_group_into_one_graphic_and_delete_as_a_whole() {
    let icon = "q 1 0 0 1 100 100 cm 0 0 10 20 re f 20 0 10 20 re f 40 0 10 20 re f Q";
    let mut doc = text_page(&format!("BT /F1 12 Tf 50 600 Td (Keep) Tj ET {icon} q 300 300 20 20 re f Q"));
    let objects = editable_objects(&doc, 0).unwrap();
    let graphics: Vec<_> = objects.iter().filter(|o| o.target.kind == ObjectKind::Graphic).collect();
    assert_eq!(graphics.len(), 2, "{objects:?}");
    assert!(close(graphics[0].rect, [100.0, 100.0, 150.0, 120.0]), "{:?}", graphics[0].rect);
    assert!(close(graphics[1].rect, [300.0, 300.0, 320.0, 320.0]), "{:?}", graphics[1].rect);
    assert_eq!(objects.iter().filter(|o| o.target.kind == ObjectKind::Text).count(), 1);
    delete_graphic(&mut doc, 0, 0).unwrap();
    let doc = reopen(&doc);
    let content = String::from_utf8_lossy(&page_content_bytes(&doc, 0)).into_owned();
    assert!(!content.contains("0 0 10 20"), "{content}");
    assert!(content.contains("(Keep)"), "{content}");
    assert!(content.contains("300 300 20 20"), "{content}");
    let after = editable_objects(&doc, 0).unwrap();
    assert_eq!(after.iter().filter(|o| o.target.kind == ObjectKind::Graphic).count(), 1, "{after:?}");
    assert_eq!(after.iter().filter(|o| o.target.kind == ObjectKind::Text).count(), 1);
}

/// Paths painted in a scope that also holds text (or an image) are one graphic each, and a
/// clip-only run (`re W n`) is not selectable artwork at all.
#[test]
fn paths_in_a_shared_scope_are_one_graphic_each_and_clips_are_not() {
    let doc = text_page("q 0 0 30 30 re f BT /F1 12 Tf 50 600 Td (A) Tj ET q 100 100 10 10 re f Q");
    let objects = editable_objects(&doc, 0).unwrap();
    let graphics: Vec<_> = objects.iter().filter(|o| o.target.kind == ObjectKind::Graphic).collect();
    assert_eq!(graphics.len(), 2, "{objects:?}");
    assert!(close(graphics[0].rect, [0.0, 0.0, 30.0, 30.0]), "{:?}", graphics[0].rect);
    assert!(close(graphics[1].rect, [100.0, 100.0, 110.0, 110.0]), "{:?}", graphics[1].rect);
    let doc = image_page_with("q 10 10 20 20 re W n Q q 100 100 200 100 cm /Im0 Do");
    assert!(page_graphics(&doc, 0).unwrap().is_empty(), "{:?}", page_graphics(&doc, 0));
    assert_eq!(images::page_images(&doc, 0).unwrap().len(), 1, "the image is still listed");
}

/// A path covering the page is background artwork, not an object to click; smaller paths
/// printed inside the same content stay selectable.
#[test]
fn a_page_sized_background_path_is_not_selectable_but_smaller_ones_are() {
    let doc = image_page_with("0 0 600 800 re f q 10 10 20 20 re f Q 100 100 200 100 cm /Im0 Do");
    let graphics = page_graphics(&doc, 0).unwrap();
    assert_eq!(graphics.len(), 1, "{graphics:?}");
    assert!(close(graphics[0].rect, [10.0, 10.0, 30.0, 30.0]), "{:?}", graphics[0].rect);
}

/// Deleting a path painted in a shared scope removes only its path and paint operators: the
/// colour set before it stays in effect for the content that follows.
#[test]
fn deleting_a_shared_path_keeps_the_state_around_it() {
    let mut doc = text_page("1 0 0 rg 0 0 20 20 re f 0 1 0 rg 35 0 20 20 re f BT /F1 12 Tf 50 600 Td (T) Tj ET");
    delete_graphic(&mut doc, 0, 0).unwrap();
    let doc = reopen(&doc);
    let content = String::from_utf8_lossy(&page_content_bytes(&doc, 0)).into_owned();
    assert!(content.contains("1 0 0 rg"), "{content}");
    assert!(content.contains("0 1 0 rg 35 0 20 20"), "{content}");
    assert!(!content.contains("0 0 20 20"), "{content}");
    let graphics = page_graphics(&doc, 0).unwrap();
    assert_eq!(graphics.len(), 1, "{graphics:?}");
    assert!(close(graphics[0].rect, [35.0, 0.0, 55.0, 20.0]), "{:?}", graphics[0].rect);
}

/// Marked content (Chrome wraps each region in `/Div <</MCID n>> BDC … EMC`, often opening it
/// outside the icon's own scope) stays balanced: deleting a graphic keeps its tags.
#[test]
fn deleting_a_graphic_keeps_marked_content_balanced() {
    let content =
        "q /Div <</MCID 0>> BDC 0 0 60 60 re f Q q 1 0 0 1 10 10 cm /P <</MCID 1>> BDC 0 0 20 20 re f EMC EMC Q BT /F1 12 Tf 50 600 Td (T) Tj ET";
    let mut doc = text_page(content);
    let before = page_content_bytes(&doc, 0);
    let tags = |bytes: &[u8]| {
        String::from_utf8_lossy(bytes).split_whitespace().filter(|t| matches!(*t, "BDC" | "EMC")).map(str::to_owned).collect::<Vec<_>>()
    };
    let expected = tags(&before);
    assert_eq!(expected.iter().filter(|t| *t == "BDC").count(), expected.iter().filter(|t| *t == "EMC").count(), "the fixture is balanced");
    delete_graphic(&mut doc, 0, 1).unwrap();
    let doc = reopen(&doc);
    let after = page_content_bytes(&doc, 0);
    assert_eq!(tags(&after), expected, "marked content keeps its operators: {}", String::from_utf8_lossy(&after));
    let graphics = page_graphics(&doc, 0).unwrap();
    assert_eq!(graphics.len(), 1, "{graphics:?}");
    assert!(close(graphics[0].rect, [0.0, 0.0, 60.0, 60.0]), "{:?}", graphics[0].rect);
}

/// A full-page background painted inside the same pure scope as an icon does not hide it: the
/// background is left out, the icon is listed on its own, and deleting it keeps the background.
#[test]
fn an_icon_inside_a_full_page_background_scope_is_still_selectable_and_deletable() {
    let mut doc = image_page_with("q 0 0 600 800 re f 1 0 0 rg 10 10 20 20 re f Q q 100 100 200 100 cm /Im0 Do");
    let graphics = page_graphics(&doc, 0).unwrap();
    assert_eq!(graphics.len(), 1, "{graphics:?}");
    assert!(close(graphics[0].rect, [10.0, 10.0, 30.0, 30.0]), "{:?}", graphics[0].rect);
    delete_graphic(&mut doc, 0, 0).unwrap();
    let doc = reopen(&doc);
    let content = String::from_utf8_lossy(&page_content_bytes(&doc, 0)).into_owned();
    assert!(content.contains("0 0 600 800 re f"), "the background stays: {content}");
    assert!(!content.contains("10 10 20 20"), "only the icon goes: {content}");
    assert_eq!(page_graphics(&doc, 0).unwrap(), Vec::new());
    assert_eq!(images::page_images(&doc, 0).unwrap().len(), 1, "the picture is untouched");
}

#[test]
fn a_group_move_of_an_unclipped_image_leaves_later_content_alone() {
    // No `q … Q` of its own: the translation must be wrapped, or it would move the caption too.
    let mut doc = image_page_with("200 0 0 100 100 100 cm /Im0 Do BT /F1 12 Tf 72 700 Td (Caption) Tj ET");
    let caption =
        |doc: &Document| crate::objects::editable_objects(doc, 0).unwrap().into_iter().find(|o| o.text.as_deref() == Some("Caption")).unwrap().rect;
    let text = caption(&doc);
    for _ in 0..3 {
        images::translate_images(&mut doc, 0, &[0], [30.0, -20.0]).unwrap();
    }
    assert!(close(images::page_images(&doc, 0).unwrap()[0].rect, [190.0, 40.0, 390.0, 140.0]));
    assert_eq!(caption(&doc), text, "the caption after the image does not move");
    assert_eq!(q_depth(&doc), 1, "one wrapper, reused by later moves");
}

#[test]
fn a_group_move_takes_the_path_clip_that_belongs_to_the_image() {
    // A picture from a design export sits under nested section clips and a curved path clip of
    // its own. Moving it without that clip used to erase it from the page.
    let content = "q 20 20 380 260 re W n 30 30 m 340 30 l 340 260 l 30 260 l h W n \
                   q 200 0 0 100 100 100 cm /Im0 Do Q Q BT /F1 12 Tf 72 700 Td (Caption) Tj ET";
    let mut doc = image_page_with(content);
    let before = images::page_images(&doc, 0).unwrap()[0].clone();
    assert!(before.visible_rect.is_some());
    let operators = |doc: &Document| pdfcraft_content::parse(&page_content_bytes(doc, 0)).ops.len();
    let expected = [before.rect[0] + 60.0, before.rect[1] - 40.0, before.rect[2] + 60.0, before.rect[3] - 40.0];
    images::translate_images(&mut doc, 0, &[0], [60.0, -40.0]).unwrap();
    let first = operators(&doc);
    let now = images::page_images(&doc, 0).unwrap()[0].clone();
    assert!(close(now.rect, expected), "{:?}", now.rect);
    assert!(close(now.visible_rect.unwrap_or_default(), expected), "the image's own clip moves with it: {:?}", now.visible_rect);
    for _ in 0..5 {
        images::translate_images(&mut doc, 0, &[0], [1.0, -2.0]).unwrap();
        assert!(images::page_images(&doc, 0).unwrap()[0].visible_rect.is_some());
    }
    assert_eq!(operators(&doc), first, "repeated group moves add no more operators than one");
    let doc = reopen(&doc);
    let after = images::page_images(&doc, 0).unwrap()[0].clone();
    assert!(close(after.rect, [expected[0] + 5.0, expected[1] - 10.0, expected[2] + 5.0, expected[3] - 10.0]));
    assert!(after.visible_rect.is_some(), "the moved clip survives saving");
}

/// A graphic in the mixed inventory moves with the paragraphs beside it: text keeps its glyphs,
/// the artwork keeps its own operators and gains one user-space translation.
#[test]
fn a_group_move_moves_a_graphic_with_the_text_beside_it() {
    let mut doc = text_page("BT /F1 12 Tf 50 600 Td (T) Tj ET q 100 100 20 20 re f Q");
    let objects = editable_objects(&doc, 0).unwrap();
    let text = objects.iter().find(|o| o.target.kind == ObjectKind::Text).unwrap().clone();
    let icon = objects.iter().find(|o| o.target.kind == ObjectKind::Graphic).unwrap().clone();
    move_objects(&mut doc, 0, &[text.target, icon.target], [10.0, 5.0]).unwrap();
    let doc = reopen(&doc);
    let after = editable_objects(&doc, 0).unwrap();
    let moved = after.iter().find(|o| o.target.kind == ObjectKind::Graphic).unwrap();
    assert!(close(moved.rect, [110.0, 105.0, 130.0, 125.0]), "{:?}", moved.rect);
    let moved_text = after.iter().find(|o| o.target.kind == ObjectKind::Text).unwrap();
    assert!(close(moved_text.rect, [text.rect[0] + 10.0, text.rect[1] + 5.0, text.rect[2] + 10.0, text.rect[3] + 5.0]), "{:?}", moved_text.rect);
    assert!(String::from_utf8_lossy(&page_content_bytes(&doc, 0)).contains("(T)"));
}

/// A whole `q … Q` graphic translates as a unit: its own saved state, nested paths and the
/// artwork and caption after it keep their place.
#[test]
fn moving_a_whole_graphic_scope_leaves_the_neighbouring_artwork_in_place() {
    let mut doc = text_page("q 1 0 0 1 100 100 cm 0 0 10 20 re f 20 0 10 20 re f Q q 300 300 20 20 re f Q BT /F1 12 Tf 50 600 Td (Keep) Tj ET");
    let icon = editable_objects(&doc, 0).unwrap().into_iter().find(|o| o.target.kind == ObjectKind::Graphic).unwrap().target;
    move_objects(&mut doc, 0, &[icon], [10.0, -5.0]).unwrap();
    let doc = reopen(&doc);
    let graphics = page_graphics(&doc, 0).unwrap();
    assert_eq!(graphics.len(), 2, "{graphics:?}");
    assert!(close(graphics[0].rect, [110.0, 95.0, 140.0, 115.0]), "{:?}", graphics[0].rect);
    assert!(close(graphics[1].rect, [300.0, 300.0, 320.0, 320.0]), "{:?}", graphics[1].rect);
    let content = String::from_utf8_lossy(&page_content_bytes(&doc, 0)).into_owned();
    assert!(content.contains("(Keep)"), "{content}");
}

/// A path painted in a scope that also holds other content moves on its own: its translation is
/// handed back after its paint, so the path and colour set after it stay where they were.
#[test]
fn moving_a_path_in_a_shared_scope_leaves_the_paths_around_it() {
    let mut doc = text_page("1 0 0 rg 0 0 20 20 re f 0 1 0 rg 35 0 20 20 re f BT /F1 12 Tf 50 600 Td (T) Tj ET");
    let objects = editable_objects(&doc, 0).unwrap();
    let first = objects
        .iter()
        .find(|o| o.target.kind == ObjectKind::Graphic && close(o.rect, [0.0, 0.0, 20.0, 20.0]))
        .expect("the first path is listed")
        .target;
    move_objects(&mut doc, 0, &[first], [10.0, 5.0]).unwrap();
    let doc = reopen(&doc);
    let after = editable_objects(&doc, 0).unwrap();
    let moved = after.iter().find(|o| o.target == first).expect("the moved path is listed");
    assert!(close(moved.rect, [10.0, 5.0, 30.0, 25.0]), "{:?}", moved.rect);
    let other = after.iter().find(|o| o.target.kind == ObjectKind::Graphic && o.target != first).expect("the other path is listed");
    assert!(close(other.rect, [35.0, 0.0, 55.0, 20.0]), "{:?}", other.rect);
    let content = String::from_utf8_lossy(&page_content_bytes(&doc, 0)).into_owned();
    assert!(content.contains("1 0 0 rg"), "the colour state stays: {content}");
    assert!(content.contains("0 1 0 rg 35 0 20 20"), "the second path stays: {content}");
}

/// Resizing maps the old box onto the new one exactly, scales the drawn geometry about its
/// top-left corner and leaves stroke widths and the caption untouched.
#[test]
fn resizing_a_graphic_maps_its_box_and_keeps_stroke_widths() {
    let mut doc = text_page("q 0 0 1 RG 2 w 0 0 50 20 re f Q BT /F1 12 Tf 50 600 Td (Keep) Tj ET");
    resize_graphic(&mut doc, 0, 0, [120.0, 150.0, 180.0, 190.0]).unwrap();
    let doc = reopen(&doc);
    let graphics = page_graphics(&doc, 0).unwrap();
    assert_eq!(graphics.len(), 1, "{graphics:?}");
    assert!(close(graphics[0].rect, [120.0, 150.0, 180.0, 190.0]), "{:?}", graphics[0].rect);
    let content = String::from_utf8_lossy(&page_content_bytes(&doc, 0)).into_owned();
    assert!(content.contains("2 w"), "stroke width does not scale: {content}");
    assert!(content.contains("(Keep)"), "{content}");
}

/// Artwork pasted or exported inside its own clip box (`re W n q … Q`) moves with that box.
/// Moving only the paths would leave the clip behind, so the object would be cut off — or,
/// moved far enough, vanish completely.
#[test]
fn moving_a_clipped_graphic_takes_its_clip_box_along() {
    let mut doc = text_page("q 50 50 30 30 re W n q 2 0 0 2 55 55 cm 0 0 10 10 re f Q Q BT /F1 12 Tf 50 600 Td (Keep) Tj ET");
    let before = page_graphics(&doc, 0).unwrap();
    assert_eq!(before.len(), 1, "{before:?}");
    assert!(close(before[0].rect, [55.0, 55.0, 75.0, 75.0]), "{:?}", before[0].rect);
    let icon = editable_objects(&doc, 0).unwrap().into_iter().find(|o| o.target.kind == ObjectKind::Graphic).unwrap().target;
    move_objects(&mut doc, 0, &[icon], [60.0, 40.0]).unwrap();
    let doc = reopen(&doc);
    let after = page_graphics(&doc, 0).unwrap();
    assert_eq!(after.len(), 1, "the moved artwork is still listed: {after:?}");
    assert!(close(after[0].rect, [115.0, 95.0, 135.0, 115.0]), "the clip moved too: {:?}", after[0].rect);
    assert!(String::from_utf8_lossy(&page_content_bytes(&doc, 0)).contains("(Keep)"));
}

/// Resizing artwork inside its own clip box grows the box with it, so the enlarged object is not
/// cut off at the old square.
#[test]
fn resizing_a_clipped_graphic_grows_past_its_old_clip_box() {
    let mut doc = text_page("q 50 50 30 30 re W n q 2 0 0 2 55 55 cm 0 0 10 10 re f Q Q");
    assert_eq!(page_graphics(&doc, 0).unwrap().len(), 1);
    resize_graphic(&mut doc, 0, 0, [55.0, 55.0, 110.0, 120.0]).unwrap();
    let doc = reopen(&doc);
    let after = page_graphics(&doc, 0).unwrap();
    assert_eq!(after.len(), 1, "{after:?}");
    assert!(close(after[0].rect, [55.0, 55.0, 110.0, 120.0]), "the whole enlarged box is listed: {:?}", after[0].rect);
}

/// Resizing one icon among several touches only its own box: the icon beside it keeps its place.
#[test]
fn resizing_one_of_two_whole_scope_icons_leaves_the_other() {
    let mut doc = text_page("q 1 0 0 1 20 200 cm 0 0 0 rg 0 0 10 20 re f Q q 1 0 0 1 120 200 cm .5 .5 .5 rg 0 0 20 20 re f Q");
    let before = page_graphics(&doc, 0).unwrap();
    assert_eq!(before.len(), 2, "{before:?}");
    resize_graphic(&mut doc, 0, 0, [40.0, 160.0, 100.0, 200.0]).unwrap();
    let doc = reopen(&doc);
    let after = page_graphics(&doc, 0).unwrap();
    let content = String::from_utf8_lossy(&page_content_bytes(&doc, 0)).into_owned();
    assert_eq!(after.len(), 2, "{after:?} in {content}");
    assert!(close(after[0].rect, [40.0, 160.0, 100.0, 200.0]), "{:?} in {content}", after[0].rect);
    assert!(close(after[1].rect, [120.0, 200.0, 140.0, 220.0]), "{:?} in {content}", after[1].rect);
}

/// A graphic drawn inside a scaled placement still moves and resizes in page points: the edit
/// conjugates its user-space change through the placement, so a 10-point move moves it 10 points
/// on the page rather than 10 points in the icon's own coordinates.
#[test]
fn moving_and_resizing_a_graphic_inside_a_scaled_placement_use_page_points() {
    let mut doc = text_page("q 2 0 0 2 100 100 cm 0 0 10 20 re f Q");
    let icon = editable_objects(&doc, 0).unwrap().into_iter().find(|o| o.target.kind == ObjectKind::Graphic).unwrap();
    assert!(close(icon.rect, [100.0, 100.0, 120.0, 140.0]), "{:?}", icon.rect);
    move_objects(&mut doc, 0, &[icon.target], [10.0, 5.0]).unwrap();
    let mut doc = reopen(&doc);
    let after_move = page_graphics(&doc, 0).unwrap();
    assert!(close(after_move[0].rect, [110.0, 105.0, 130.0, 145.0]), "{:?}", after_move[0].rect);
    resize_graphic(&mut doc, 0, 0, [120.0, 120.0, 160.0, 200.0]).unwrap();
    let doc = reopen(&doc);
    let after_resize = page_graphics(&doc, 0).unwrap();
    assert!(close(after_resize[0].rect, [120.0, 120.0, 160.0, 200.0]), "{:?}", after_resize[0].rect);
}

/// A resize names a graphic in the current inventory, needs a finite, positive box and refuses
/// a box the graphic already has; a refusal changes nothing.
#[test]
fn resizing_a_graphic_refuses_a_missing_index_a_degenerate_box_and_a_no_op() {
    let mut doc = text_page("q 100 100 20 20 re f Q");
    let original = pdfcraft_cos::write_full(&doc, &SaveOptions::default()).unwrap();
    assert!(resize_graphic(&mut doc, 0, 9, [0.0, 0.0, 10.0, 10.0]).unwrap_err().to_string().contains("has no graphic"));
    assert!(delete_graphic(&mut doc, 0, usize::MAX).is_err(), "the largest index is a missing graphic, not an overflow");
    assert!(resize_graphic(&mut doc, 0, usize::MAX, [0.0, 0.0, 10.0, 10.0]).is_err());
    assert!(resize_graphic(&mut doc, 0, 0, [0.0, 0.0, 0.0, 10.0]).is_err());
    assert!(resize_graphic(&mut doc, 0, 0, [100.0, 100.0, 120.0, 120.0]).unwrap_err().to_string().contains("already"));
    assert!(resize_graphic(&mut doc, 0, 0, [0.0, 0.0, 1e13, 1e13]).is_err(), "an out-of-range box is refused");
    assert_eq!(pdfcraft_cos::write_full(&doc, &SaveOptions::default()).unwrap(), original);
}
/// A horizontal rule has no area of its own, but its stroke makes it visible: it is listed and
/// can be deleted like any other graphic.
#[test]
fn a_flat_stroked_rule_is_listed_and_deleted() {
    let mut doc = text_page("q 2 w 10 50 m 90 50 l S Q");
    let graphics = page_graphics(&doc, 0).unwrap();
    assert_eq!(graphics.len(), 1, "{graphics:?}");
    assert!(close(graphics[0].rect, [9.0, 49.0, 91.0, 51.0]), "{:?}", graphics[0].rect);
    delete_graphics(&mut doc, 0, &[0]).unwrap();
    let doc = reopen(&doc);
    assert!(page_graphics(&doc, 0).unwrap().is_empty());
}

/// A path that paints and clips keeps its clip when it is deleted: the clip also applies to the
/// content after it, so only the paint goes (replaced by `n`).
#[test]
fn deleting_a_path_that_also_clips_keeps_its_clip() {
    let mut doc = text_page("q 0 0 20 20 re W f BT /F1 12 Tf 50 600 Td (x) Tj ET 10 10 30 30 re f Q");
    let graphics = page_graphics(&doc, 0).unwrap();
    assert!(graphics.iter().any(|g| close(g.rect, [10.0, 10.0, 20.0, 20.0])), "cut to the clip: {graphics:?}");
    let index = graphics.iter().position(|g| close(g.rect, [0.0, 0.0, 20.0, 20.0])).unwrap();
    delete_graphics(&mut doc, 0, &[index]).unwrap();
    let doc = reopen(&doc);
    let graphics = page_graphics(&doc, 0).unwrap();
    assert!(!graphics.iter().any(|g| close(g.rect, [0.0, 0.0, 20.0, 20.0])), "{graphics:?}");
    assert!(graphics.iter().any(|g| close(g.rect, [10.0, 10.0, 20.0, 20.0])), "the later path is still clipped: {graphics:?}");
    let ops = page_ops(&doc);
    let w = ops.iter().position(|op| op.is("W")).expect("the clip operator stays");
    assert!(ops[w + 1].is("n"), "the paint is replaced by n: {ops:?}");
}

/// Moving or resizing a path that also clips would move or scale the clip of the content after
/// it, so both are refused and nothing changes.
#[test]
fn moving_or_resizing_a_path_that_also_clips_is_refused() {
    let mut doc = text_page("q 0 0 20 20 re W f BT /F1 12 Tf 50 600 Td (x) Tj ET 10 10 30 30 re f Q");
    let index = page_graphics(&doc, 0).unwrap().iter().position(|g| close(g.rect, [0.0, 0.0, 20.0, 20.0])).unwrap();
    let before = bytes(&doc);
    assert!(move_objects(&mut doc, 0, &[graphic(index)], [10.0, 0.0]).is_err());
    assert_eq!(bytes(&doc), before);
    assert!(resize_graphic(&mut doc, 0, index, [0.0, 0.0, 40.0, 40.0]).is_err());
    assert_eq!(bytes(&doc), before);
}

/// A clip inside a single-path stroke run in a scope shared with text is rewritten with the path,
/// so the resize is refused.
#[test]
fn resizing_a_stroked_run_with_its_own_clip_is_refused() {
    let mut doc = text_page("q 5 w 20 20 50 50 re W S BT /F1 12 Tf 50 600 Td (x) Tj ET Q");
    let g = &page_graphics(&doc, 0).unwrap()[0];
    assert!(!page_ops(&doc)[g.start].is("q"), "a shared-scope run, not a whole scope");
    let before = bytes(&doc);
    assert!(resize_graphic(&mut doc, 0, 0, [20.0, 20.0, 120.0, 90.0]).is_err());
    assert_eq!(bytes(&doc), before);
}

/// A flat rule keeps its stroke width: asking for the same height is an identity scale, while its
/// length still changes.
#[test]
fn a_flat_stroked_rule_can_change_length() {
    let mut doc = text_page("q 2 w 10 50 m 90 50 l S Q");
    resize_graphic(&mut doc, 0, 0, [9.0, 49.0, 181.0, 51.0]).unwrap();
    let doc = reopen(&doc);
    let graphic = &page_graphics(&doc, 0).unwrap()[0];
    assert!(close(graphic.rect, [9.0, 49.0, 181.0, 51.0]), "{:?}", graphic.rect);
}

/// Content that does not decode can change the transform of everything after it, so the listed
/// geometry would be a guess: the page is refused.
#[test]
fn graphics_are_not_listed_after_content_that_does_not_decode() {
    let mut doc = split_page("", "q 10 10 20 20 re f Q");
    assert_eq!(page_graphics(&doc, 0).unwrap().len(), 1, "the control lists its graphic");
    let mut dict = pdfcraft_cos::Dict::new();
    dict.set(b"Filter".to_vec(), Object::name("NoSuchFilter"));
    doc.set(pdfcraft_cos::ObjRef::new(4, 0), pdfcraft_cos::Stream::from_raw(dict, b"2 0 0 2 0 0 cm".to_vec()));
    assert!(page_graphics(&doc, 0).is_err(), "{:?}", page_graphics(&doc, 0));
}

/// A nested scope that only sets a clip paints nothing and its clip ends at its own `Q`, so it
/// does not split the icon around it; one with other content still does.
#[test]
fn a_clip_only_scope_inside_an_icon_keeps_it_one_graphic() {
    let mut doc = text_page("q q 0 0 1 1 re W n Q 100 100 10 10 re f 120 100 10 10 re f Q BT /F1 12 Tf 50 600 Td (x) Tj ET");
    let graphics = page_graphics(&doc, 0).unwrap();
    assert_eq!(graphics.len(), 1, "{graphics:?}");
    assert!(close(graphics[0].rect, [100.0, 100.0, 130.0, 110.0]), "{:?}", graphics[0].rect);
    delete_graphic(&mut doc, 0, 0).unwrap();
    let doc = reopen(&doc);
    assert!(page_graphics(&doc, 0).unwrap().is_empty());
    assert!(String::from_utf8_lossy(&page_content_bytes(&doc, 0)).contains("(x)"));
    let with_text = text_page("q q 0 0 1 1 re W n BT /F1 12 Tf 50 600 Td (y) Tj ET Q 100 100 10 10 re f 120 100 10 10 re f Q");
    assert_eq!(page_graphics(&with_text, 0).unwrap().len(), 2, "content in the nested scope still disqualifies the parent");
}

/// An ExtGState's `/LW` sets the line width as `w` does, and `Q` gives the old one back.
#[test]
fn a_line_width_set_by_an_extgstate_sizes_the_stroke() {
    let mut doc = text_page("q /Wide gs 10 50 m 90 50 l S Q 10 150 m 90 150 l S");
    let (page, dict) = {
        let p = &pdfcraft_model::pages(&doc)[0];
        (p.obj, p.dict.clone())
    };
    let mut wide = pdfcraft_cos::Dict::new();
    wide.set(b"LW".to_vec(), Object::from(20));
    let mut states = pdfcraft_cos::Dict::new();
    states.set(b"Wide".to_vec(), Object::Dict(wide));
    let mut res = doc.resolve(dict.get(b"Resources").unwrap()).as_dict().unwrap().clone();
    res.set(b"ExtGState".to_vec(), Object::Dict(states));
    doc.update_dict(page, |d| d.set(b"Resources".to_vec(), Object::Dict(res))).unwrap();
    let graphics = page_graphics(&doc, 0).unwrap();
    let by_w = page_graphics(&text_page("q 20 w 10 50 m 90 50 l S Q"), 0).unwrap();
    assert!(close(graphics[0].rect, by_w[0].rect), "{:?} vs {:?}", graphics[0].rect, by_w[0].rect);
    let height = |g: &PageGraphic| g.rect[3] - g.rect[1];
    assert!(height(&graphics[1]) < height(&graphics[0]), "the width is restored by Q: {graphics:?}");
}

/// A zero-width line is a hairline, not an invisible stroke: it is listed, resized and deleted.
#[test]
fn a_zero_width_rule_is_listed_resized_and_deleted() {
    let content = "q 0 w 10 50 m 90 50 l S Q";
    let mut doc = text_page(content);
    let graphics = page_graphics(&doc, 0).unwrap();
    assert_eq!(graphics.len(), 1, "{graphics:?}");
    let r = graphics[0].rect;
    assert!(r[3] > r[1] && r[0] <= 10.0 && r[2] >= 90.0 && r[1] <= 50.0 && r[3] >= 50.0, "{r:?}");
    resize_graphic(&mut doc, 0, 0, [r[0], r[1], r[0] + 2.0 * (r[2] - r[0]), r[3]]).unwrap();
    let doc = reopen(&doc);
    let grown = page_graphics(&doc, 0).unwrap();
    assert!(grown[0].rect[2] - grown[0].rect[0] > r[2] - r[0], "{:?}", grown[0].rect);
    assert!(String::from_utf8_lossy(&page_content_bytes(&doc, 0)).contains("q 0 w "));
    let mut fresh = text_page(content);
    delete_graphic(&mut fresh, 0, 0).unwrap();
    assert!(page_graphics(&reopen(&fresh), 0).unwrap().is_empty());
}

/// A negative line width is the thinnest line (0), as the renderer draws it, from `w` and `/LW`.
#[test]
fn a_negative_line_width_is_listed_as_a_zero_width_rule() {
    let zero = page_graphics(&text_page("q 0 w 10 50 m 90 50 l S Q"), 0).unwrap();
    let negative = page_graphics(&text_page("q -6 w 10 50 m 90 50 l S Q"), 0).unwrap();
    assert_eq!(negative.len(), 1, "{negative:?}");
    assert!(close(negative[0].rect, zero[0].rect), "{:?} vs {:?}", negative[0].rect, zero[0].rect);

    let mut doc = text_page("q /Thin gs 10 50 m 90 50 l S Q");
    let (page, dict) = {
        let p = &pdfcraft_model::pages(&doc)[0];
        (p.obj, p.dict.clone())
    };
    let mut thin = pdfcraft_cos::Dict::new();
    thin.set(b"LW".to_vec(), Object::from(-6));
    let mut states = pdfcraft_cos::Dict::new();
    states.set(b"Thin".to_vec(), Object::Dict(thin));
    let mut res = doc.resolve(dict.get(b"Resources").unwrap()).as_dict().unwrap().clone();
    res.set(b"ExtGState".to_vec(), Object::Dict(states));
    doc.update_dict(page, |d| d.set(b"Resources".to_vec(), Object::Dict(res))).unwrap();
    let via_gs = page_graphics(&doc, 0).unwrap();
    assert_eq!(via_gs.len(), 1, "{via_gs:?}");
    assert!(close(via_gs[0].rect, zero[0].rect), "{:?} vs {:?}", via_gs[0].rect, zero[0].rect);
}

/// A width between the coordinate bound and `f32::MAX` makes the listing refuse the page rather
/// than keep the previous width; one overflowing f32 still maps to zero like the renderer's.
#[test]
fn a_line_width_past_the_coordinate_bound_refuses_to_list_the_page_graphics() {
    let too_wide = "q 20 w 10000000000000 w 10 50 m 90 50 l S Q";
    assert!(page_graphics(&text_page(too_wide), 0).is_err());
    let mut doc = text_page("q /Huge gs 10 50 m 90 50 l S Q");
    let (page, dict) = {
        let p = &pdfcraft_model::pages(&doc)[0];
        (p.obj, p.dict.clone())
    };
    let mut huge = pdfcraft_cos::Dict::new();
    huge.set(b"LW".to_vec(), Object::Int(10_000_000_000_000));
    let mut states = pdfcraft_cos::Dict::new();
    states.set(b"Huge".to_vec(), Object::Dict(huge));
    let mut res = doc.resolve(dict.get(b"Resources").unwrap()).as_dict().unwrap().clone();
    res.set(b"ExtGState".to_vec(), Object::Dict(states));
    doc.update_dict(page, |d| d.set(b"Resources".to_vec(), Object::Dict(res))).unwrap();
    assert!(page_graphics(&doc, 0).is_err());
    let overflow = page_graphics(&text_page("q 1e39 w 10 50 m 90 50 l S Q"), 0).unwrap();
    let zero = page_graphics(&text_page("q 0 w 10 50 m 90 50 l S Q"), 0).unwrap();
    assert!(close(overflow[0].rect, zero[0].rect), "{:?} vs {:?}", overflow[0].rect, zero[0].rect);
}

/// A Separation or DeviceN space whose colourants are all `/None` paints nothing, so its paths are
/// not listed; `q`/`Q` restores the fill colour space, and a visiting space paints again.
#[test]
fn separation_none_paint_is_not_listed() {
    let with_space = |content: &str| {
        let mut doc = text_page(content);
        let (page, dict) = {
            let p = &pdfcraft_model::pages(&doc)[0];
            (p.obj, p.dict.clone())
        };
        let mut spaces = pdfcraft_cos::Dict::new();
        spaces.set(
            b"NoneSpace".to_vec(),
            Object::Array(vec![Object::name("Separation"), Object::name("None"), Object::name("DeviceCMYK"), Object::Int(0)]),
        );
        spaces.set(
            b"AllSpace".to_vec(),
            Object::Array(vec![Object::name("Separation"), Object::name("All"), Object::name("DeviceCMYK"), Object::Int(0)]),
        );
        let mut res = doc.resolve(dict.get(b"Resources").unwrap()).as_dict().unwrap().clone();
        res.set(b"ColorSpace".to_vec(), Object::Dict(spaces));
        doc.update_dict(page, |d| d.set(b"Resources".to_vec(), Object::Dict(res))).unwrap();
        page_graphics(&doc, 0).unwrap()
    };
    assert!(with_space("/NoneSpace cs 1 scn 10 10 20 20 re f").is_empty(), "a /None fill paints nothing");
    let all = with_space("/AllSpace cs 1 scn 10 10 20 20 re f");
    assert_eq!(all.len(), 1, "a /Separation /All fill paints: {all:?}");
    let restored = with_space("q /NoneSpace cs 1 scn 10 10 20 20 re f Q 1 scn 80 80 20 20 re f");
    assert_eq!(restored.len(), 1, "the outer DeviceGray fill paints after Q: {restored:?}");
    assert!(restored[0].rect[0] >= 79.0 && restored[0].rect[1] >= 79.0, "only the outer fill is listed: {:?}", restored[0].rect);
    let stroked = with_space("/NoneSpace CS 1 SCN 10 50 m 90 50 l S");
    assert!(stroked.is_empty(), "a /None stroke paints nothing: {stroked:?}");
    let device_fill = with_space("/NoneSpace cs 1 0 0 rg 10 10 20 20 re f");
    assert_eq!(device_fill.len(), 1, "a device fill paints after /None: {device_fill:?}");
    let device_stroke = with_space("/NoneSpace CS 1 0 0 RG 10 50 m 90 50 l S");
    assert_eq!(device_stroke.len(), 1, "a device stroke paints after /None: {device_stroke:?}");
}

/// A graphic that moves out of the inventory is the one that would be listed last: a count of
/// independent graphics, then a scope that splits once its union becomes a page-sized background.
fn crowded_page(independent: usize) -> Document {
    text_page(&format!("{}q -50 0 10 800 re f 530 0 70 800 re f Q", "q 300 300 1 1 re f Q ".repeat(independent)))
}

/// A move that leaves the page with more graphics than the inventory lists is refused, so the
/// graphics stay selectable; a page that already left them out still moves its text.
#[test]
fn a_move_that_would_leave_the_graphics_unlisted_is_refused() {
    let mut doc = crowded_page(9_999);
    assert!(!object_inventory(&doc, 0).unwrap().graphics_omitted);
    let strip = page_graphics(&doc, 0).unwrap().iter().position(|g| close(g.rect, [530.0, 0.0, 600.0, 800.0])).unwrap();
    let before = bytes(&doc);
    assert!(move_objects(&mut doc, 0, &[graphic(strip)], [50.0, 0.0]).is_err());
    assert_eq!(bytes(&doc), before);
    let mut one_fewer = crowded_page(9_998);
    let strip = page_graphics(&one_fewer, 0).unwrap().iter().position(|g| close(g.rect, [530.0, 0.0, 600.0, 800.0])).unwrap();
    move_objects(&mut one_fewer, 0, &[graphic(strip)], [50.0, 0.0]).unwrap();
    assert!(!object_inventory(&one_fewer, 0).unwrap().graphics_omitted);
    let mut omitted = text_page(&format!("BT /F1 12 Tf 50 600 Td (Keep) Tj ET {}", "q 0 0 1 1 re f Q ".repeat(12_000)));
    assert!(object_inventory(&omitted, 0).unwrap().graphics_omitted);
    move_objects(&mut omitted, 0, &[ObjectTarget { kind: ObjectKind::Text, index: 0 }], [5.0, 0.0]).unwrap();
}

/// A fixed clip keeps the graphic from the requested size: the result is judged against the
/// request to the rounding of the numbers, not a share of its size.
#[test]
fn a_resize_cut_short_by_a_fixed_clip_is_refused() {
    let mut clipped = text_page("0 0 30 30 re W n 10 10 20 10 re f");
    let before = bytes(&clipped);
    assert!(resize_graphic(&mut clipped, 0, 0, [10.0, 10.0, 31.0, 20.0]).is_err());
    assert_eq!(bytes(&clipped), before);
    let mut free = text_page("10 10 20 10 re f");
    resize_graphic(&mut free, 0, 0, [10.0, 10.0, 31.0, 20.0]).unwrap();
    assert!(close(page_graphics(&reopen(&free), 0).unwrap()[0].rect, [10.0, 10.0, 31.0, 20.0]));
}

/// A stroked graphic may resize inside a fixed clip that still contains the whole result; the
/// clip stays as it was, and one that would cut the result short still refuses the resize.
#[test]
fn a_stroked_graphic_resizes_inside_a_fixed_clip_that_holds_the_result() {
    let mut clipped = text_page("0 0 90 90 re W n 4 w 20 20 10 10 re S");
    resize_graphic(&mut clipped, 0, 0, [18.0, 18.0, 42.0, 32.0]).unwrap();
    let reopened = reopen(&clipped);
    assert!(close(page_graphics(&reopened, 0).unwrap()[0].rect, [18.0, 18.0, 42.0, 32.0]));
    assert!(String::from_utf8_lossy(&page_content_bytes(&reopened, 0)).contains("0 0 90 90 re W n"));
    let mut cut = text_page("0 0 90 90 re W n 4 w 20 20 10 10 re S");
    let before = bytes(&cut);
    assert!(resize_graphic(&mut cut, 0, 0, [18.0, 18.0, 95.0, 32.0]).is_err());
    assert_eq!(bytes(&cut), before);
}

/// The post-resize check allows for rounding only, and the rewrite does not round: a graphic far
/// from the origin still gets the requested box.
#[test]
fn a_resize_far_from_the_origin_keeps_the_requested_box() {
    let mut doc = text_page("q 500 500 20 20 re f Q");
    resize_graphic(&mut doc, 0, 0, [500.0, 500.0, 524.6913, 524.6913]).unwrap();
    assert!(close(page_graphics(&reopen(&doc), 0).unwrap()[0].rect, [500.0, 500.0, 524.6913, 524.6913]));
}

/// The same inside a scope that scales down, so the rewrite's own coordinates are large.
#[test]
fn a_resize_in_a_scaled_scope_with_large_local_coordinates_keeps_the_requested_box() {
    let mut scaled = text_page("q 0.05 0 0 0.05 0 0 cm 6000 6000 200 200 re f Q");
    let before = page_graphics(&scaled, 0).unwrap()[0].rect;
    let want = [before[0], before[1], before[0] + 24.6913, before[1] + 24.6913];
    resize_graphic(&mut scaled, 0, 0, want).unwrap();
    assert!(close(page_graphics(&reopen(&scaled), 0).unwrap()[0].rect, want));
}

/// A resize with no part on the page drops the graphic from the inventory: it is refused rather
/// than matched to another tiny graphic near the origin.
#[test]
fn a_resize_off_the_page_is_refused() {
    let mut doc = text_page("q 100 100 20 20 re f Q q 0.25 0.25 1 1 re f Q");
    let before = bytes(&doc);
    assert!(resize_graphic(&mut doc, 0, 0, [-20.0, -20.0, -10.0, -10.0]).is_err());
    assert_eq!(bytes(&doc), before);
}

/// The graphic that was resized must be the one with the requested box: another graphic that
/// already has that box does not stand in for one that left its clip.
#[test]
fn a_resize_that_drops_the_graphic_is_refused_even_if_another_matches() {
    let mut doc = text_page("q 100 100 20 20 re f Q q 0 0 50 50 re W n 10 10 20 20 re f BT /F1 12 Tf 50 600 Td (x) Tj ET Q");
    let before = bytes(&doc);
    assert!(resize_graphic(&mut doc, 0, 1, [100.0, 100.0, 120.0, 120.0]).is_err());
    assert_eq!(bytes(&doc), before);
}

/// A stroke's height is its own, not the widest scale of the transform it is drawn in.
#[test]
fn a_stroke_in_a_stretched_scope_keeps_its_own_height() {
    let mut doc = text_page("q 2 0 0 1 0 0 cm 4 w 10 50 m 90 50 l S Q");
    let graphics = page_graphics(&doc, 0).unwrap();
    assert_eq!(graphics.len(), 1, "{graphics:?}");
    assert!(close(graphics[0].rect, [16.0, 48.0, 184.0, 52.0]), "{:?}", graphics[0].rect);
    resize_graphic(&mut doc, 0, 0, [16.0, 48.0, 300.0, 52.0]).unwrap();
    let doc = reopen(&doc);
    assert!(close(page_graphics(&doc, 0).unwrap()[0].rect, [16.0, 48.0, 300.0, 52.0]));
    let ops = page_ops(&doc);
    assert!(ops.iter().any(|op| op.is("cm") && op.nums::<6>() == Some([2.0, 0.0, 0.0, 1.0, 0.0, 0.0])), "{ops:?}");
    assert!(ops.iter().any(|op| op.is("w") && op.operands.first().and_then(Object::as_f64) == Some(4.0)), "{ops:?}");
}

/// A request equal to the strokes' own extent is reached at a positive scale: the fill shrinks
/// under the stroke, which keeps its width.
#[test]
fn a_stroke_and_a_fill_shrink_to_the_strokes_own_extent() {
    let mut doc = text_page("q 20 w 50 100 m 150 100 l S 50 115 100 5 re f Q");
    let graphics = page_graphics(&doc, 0).unwrap();
    assert!(close(graphics[0].rect, [40.0, 90.0, 160.0, 120.0]), "{:?}", graphics[0].rect);
    resize_graphic(&mut doc, 0, 0, [40.0, 90.0, 160.0, 110.0]).unwrap();
    let doc = reopen(&doc);
    let graphics = page_graphics(&doc, 0).unwrap();
    assert_eq!(graphics.len(), 1, "{graphics:?}");
    assert!(close(graphics[0].rect, [40.0, 90.0, 160.0, 110.0]), "{:?}", graphics[0].rect);

    // Below the stroke's own extent no scale helps.
    let mut doc = text_page("q 20 w 50 100 m 150 100 l S 50 115 100 5 re f Q");
    let before = bytes(&doc);
    assert!(resize_graphic(&mut doc, 0, 0, [40.0, 90.0, 160.0, 109.0]).is_err());
    assert_eq!(bytes(&doc), before);

    // A stroked square reaches its stroke-only extent at scale 0 alone: refused.
    let mut doc = text_page("q 4 w 0 100 10 10 re S Q");
    let before = bytes(&doc);
    assert!(resize_graphic(&mut doc, 0, 0, [-2.0, 98.0, 2.0, 112.0]).is_err());
    assert_eq!(bytes(&doc), before);
}

/// The thickest stroke need not sit at the origin of the fit.
#[test]
fn a_stroke_above_a_fill_shrinks_to_the_strokes_own_extent() {
    let mut doc = text_page("q 20 w 50 100 m 150 100 l S 50 80 100 5 re f Q");
    let graphics = page_graphics(&doc, 0).unwrap();
    assert!(close(graphics[0].rect, [40.0, 80.0, 160.0, 110.0]), "{:?}", graphics[0].rect);
    resize_graphic(&mut doc, 0, 0, [40.0, 90.0, 160.0, 110.0]).unwrap();
    let doc = reopen(&doc);
    assert!(close(page_graphics(&doc, 0).unwrap()[0].rect, [40.0, 90.0, 160.0, 110.0]));
}

/// A path a non-rectangular clip hides is not listed: the box of the clip is not its shape.
#[test]
fn a_path_a_triangular_clip_hides_is_not_listed() {
    for clip in ["W", "W*"] {
        let doc = text_page(&format!("0 0 m 100 0 l 0 100 l h {clip} n 80 80 10 10 re f 10 10 10 10 re f"));
        let graphics = page_graphics(&doc, 0).unwrap();
        assert_eq!(graphics.len(), 1, "{clip}: {graphics:?}");
        assert!(close(graphics[0].rect, [10.0, 10.0, 20.0, 20.0]), "{clip}: {:?}", graphics[0].rect);
    }
    // What a curved clip lets through is still listed.
    let doc = text_page("0 0 m 100 0 l 100 50 l 100 100 50 100 50 100 c 0 100 l h W n 40 40 10 10 re f");
    assert_eq!(page_graphics(&doc, 0).unwrap().len(), 1);
}

/// A clip with more geometry than the scanner can test leaves the page's graphics unlisted
/// instead of being treated as its bounding box.
#[test]
fn a_clip_too_complex_to_evaluate_leaves_the_graphics_unlisted() {
    let mut content = String::from("0 0 m ");
    for i in 0..6_000 {
        let x = f64::from(i) * 0.1;
        content.push_str(&format!("{:.2} 5 {:.2} 0 {:.2} 2 c ", x + 0.03, x + 0.06, x + 0.1));
    }
    content.push_str("600 800 l 0 800 l h W n ");
    content.push_str(&"q 100 400 1 1 re f Q ".repeat(1_000));
    let doc = text_page(&content);
    let error = page_graphics(&doc, 0).unwrap_err().to_string();
    assert!(error.contains("too complex"), "{error}");
    assert!(object_inventory(&doc, 0).unwrap().graphics_omitted);
}

/// Only a filled rectangle covering the page is background: a thin diagonal rule has a page-sized
/// box and is still an object.
#[test]
fn a_diagonal_rule_across_the_page_is_listed_and_deleted() {
    let mut doc = text_page("q 2 w 0 0 m 600 800 l S Q");
    let graphics = page_graphics(&doc, 0).unwrap();
    assert_eq!(graphics.len(), 1, "{graphics:?}");
    assert!(close(graphics[0].rect, [0.0, 0.0, 600.0, 800.0]), "{:?}", graphics[0].rect);
    delete_graphic(&mut doc, 0, 0).unwrap();
    let doc = reopen(&doc);
    assert!(page_graphics(&doc, 0).unwrap().is_empty());
    assert!(!streams(&doc, 0).join(" ").contains("600 800 l"));

    // A filled page-sized rectangle is still left out, and the icon on it is listed.
    let doc = image_page_with("0 0 600 800 re f q 10 10 20 20 re f Q 100 100 200 100 cm /Im0 Do");
    let graphics = page_graphics(&doc, 0).unwrap();
    assert_eq!(graphics.len(), 1, "{graphics:?}");
    assert!(close(graphics[0].rect, [10.0, 10.0, 30.0, 30.0]), "{:?}", graphics[0].rect);

    // Filling inside a clip: the clip's box is the whole painted artwork.
    let doc = text_page("10 10 50 50 re W n 0 0 600 800 re f");
    let graphics = page_graphics(&doc, 0).unwrap();
    assert_eq!(graphics.len(), 1, "{graphics:?}");
    assert!(close(graphics[0].rect, [10.0, 10.0, 60.0, 60.0]), "{:?}", graphics[0].rect);
}

/// A graphic the crop box cuts is fitted by its whole painted box: that is what the transform
/// moves. A clip inside a whole scope still scales with it.
#[test]
fn a_resize_of_a_graphic_the_crop_cuts_fits_its_painted_box() {
    let mut doc = text_page("-10 10 20 10 re f");
    let graphics = page_graphics(&doc, 0).unwrap();
    assert!(close(graphics[0].rect, [0.0, 10.0, 10.0, 20.0]), "{:?}", graphics[0].rect);
    resize_graphic(&mut doc, 0, 0, [20.0, 10.0, 40.0, 20.0]).unwrap();
    let doc = reopen(&doc);
    assert!(close(page_graphics(&doc, 0).unwrap()[0].rect, [20.0, 10.0, 40.0, 20.0]));

    let mut doc = text_page("q 20 20 10 10 re W n 20 20 20 20 re f Q");
    resize_graphic(&mut doc, 0, 0, [20.0, 20.0, 40.0, 40.0]).unwrap();
    let doc = reopen(&doc);
    assert!(close(page_graphics(&doc, 0).unwrap()[0].rect, [20.0, 20.0, 40.0, 40.0]));
}

/// A clip that hides the stroke centerlines but exposes part of a miter join still lists the path.
#[test]
fn a_clipped_stroke_showing_only_the_miter_is_listed() {
    let doc = text_page("210 108 10 4 re W n q 1 J 0 j 10 w 100 100 m 185 110 l 100 120 l S Q");
    let graphics = page_graphics(&doc, 0).unwrap();
    assert_eq!(graphics.len(), 1, "{graphics:?}");
    assert!(close(graphics[0].rect, [210.0, 108.0, 220.0, 112.0]), "{:?}", graphics[0].rect);
}

/// Dashed curve bounds follow the curve extrema, not the chord between flattened endpoints.
#[test]
fn dashed_curve_bounds_include_the_curve_extrema() {
    let doc = text_page("q 1 J 1 j .02 w [1000 10] 0 d 100 100 m 105 100.08 115 100.08 120 100 c S Q");
    let graphics = page_graphics(&doc, 0).unwrap();
    assert_eq!(graphics.len(), 1, "{graphics:?}");
    let rect = graphics[0].rect;
    assert!((rect[3] - 100.07).abs() < 0.01, "{rect:?}");
    assert!((rect[1] - 99.99).abs() < 0.01, "{rect:?}");
}

/// A pattern's phase does not follow a moved transform, so moving or resizing it is refused.
#[test]
fn moving_or_resizing_a_patterned_graphic_is_refused() {
    let mut doc = text_page("q /Pattern cs /P1 scn 20 20 40 40 re f Q");
    assert_eq!(page_graphics(&doc, 0).unwrap().len(), 1);
    let before = bytes(&doc);
    let error = move_objects(&mut doc, 0, &[graphic(0)], [5.0, 0.0]).unwrap_err();
    assert!(error.to_string().contains("pattern"), "{error}");
    assert_eq!(bytes(&doc), before);
    let error = resize_graphic(&mut doc, 0, 0, [30.0, 30.0, 90.0, 90.0]).unwrap_err();
    assert!(error.to_string().contains("pattern"), "{error}");
    assert_eq!(bytes(&doc), before);
}

/// The paste paint probe uses the graphic's non-rectangular clip, not only its box.
#[test]
fn the_paint_probe_honours_a_triangular_clip() {
    let doc = text_page("q 0 100 m 100 100 l 100 0 l h W n 0 0 100 100 re f Q");
    assert_eq!(graphic_paints_in_rect(&doc, 0, 0, [0.0, 0.0], [0.0, 0.0, 10.0, 10.0]).unwrap(), Some(false));
    assert_eq!(graphic_paints_in_rect(&doc, 0, 0, [0.0, 0.0], [90.0, 40.0, 100.0, 60.0]).unwrap(), Some(true));
}

/// The paste paint probe intersects each run with its rectangular clip.
#[test]
fn the_paint_probe_applies_a_rectangular_clip() {
    let doc = text_page("q 100 100 110 110 re W n 110 110 m 200 110 l 200 200 l 110 160 l h 30 190 10 10 re f Q");
    assert_eq!(graphic_paints_in_rect(&doc, 0, 0, [0.0, 0.0], [30.0, 190.0, 40.0, 200.0]).unwrap(), Some(false));
    assert_eq!(graphic_paints_in_rect(&doc, 0, 0, [0.0, 0.0], [120.0, 120.0, 130.0, 130.0]).unwrap(), Some(true));
}

/// The paste paint probe tests the ink of a solid stroke-only run, not just its bounding box.
#[test]
fn the_paint_probe_tests_a_solid_stroke_only_run() {
    let doc = text_page("q 4 w 0 0 m 100 100 l S Q");
    assert_eq!(graphic_paints_in_rect(&doc, 0, 0, [0.0, 0.0], [80.0, 10.0, 90.0, 20.0]).unwrap(), Some(false));
    assert_eq!(graphic_paints_in_rect(&doc, 0, 0, [0.0, 0.0], [45.0, 45.0, 55.0, 55.0]).unwrap(), Some(true));
}

/// The paste paint probe requires every grouped member to paint inside the target box.
#[test]
fn the_paint_probe_requires_every_grouped_member() {
    let doc = text_page("q 0 100 m 100 100 l 100 0 l h f 35 35 3 3 re f Q");
    assert_eq!(graphic_paints_in_rect(&doc, 0, 0, [0.0, 0.0], [0.0, 0.0, 40.0, 40.0]).unwrap(), Some(false));
    assert_eq!(graphic_paints_in_rect(&doc, 0, 0, [0.0, 0.0], [0.0, 0.0, 100.0, 100.0]).unwrap(), Some(true));
}

/// Two old graphics that both fit one survivor leave it ambiguous: the moved one must not be
/// mapped onto the unmoved one that happens to claim the survivor on the next row.
#[test]
fn a_survivor_that_tied_once_is_not_claimed_by_a_later_graphic() {
    let mut doc =
        text_page("q 0 100 m 100 100 l 100 0 l h W n q 80 80 10 10 re f Q BT ET Q q 0 0 m 100 0 l 0 100 l h W n q 10 10 10 10 re f Q BT ET Q");
    let before = page_graphics(&doc, 0).unwrap();
    let all: Vec<_> = editable_objects(&doc, 0).unwrap().into_iter().filter(|o| o.target.kind == ObjectKind::Graphic).collect();
    assert_eq!(all.len(), before.len(), "{before:?}");
    assert!(all.len() >= 2, "{before:?}");
    let last = all.last().unwrap().target;
    let mapped = move_objects(&mut doc, 0, &[last], [70.0, 70.0]).unwrap();
    // Whatever the moved graphic maps to, it is never the index of another, unmoved graphic.
    assert_eq!(mapped.len(), 1);
    assert_eq!(mapped[0].1, None, "{before:?} {mapped:?}");
}

/// Two cubic traversals that cancel under the winding rule leave only the small notch filled:
/// the listed box is the painted region, not the path's bounds.
#[test]
fn a_curve_retraced_by_the_winding_rule_lists_only_what_is_painted() {
    let doc = text_page("q 100 100 m 100 200 200 200 200 100 c 200 200 100 200 100 100 c 110 100 l 110 110 l 100 110 l h f Q");
    let graphics = page_graphics(&doc, 0).unwrap();
    assert_eq!(graphics.len(), 1, "{graphics:?}");
    let rect = graphics[0].rect;
    assert!(rect[3] < 150.0 && rect[2] < 150.0, "the cancelled arch is not painted: {rect:?}");
}

/// A path that fills and strokes keeps its dash pattern for the paint probe: a zero-area fill adds
/// no ink, so a box in a gap of the dashes is not painted while a box on a dash is.
#[test]
fn the_paint_probe_honours_the_dashes_of_a_filled_and_stroked_path() {
    let doc = text_page("q 2 w [10 90] 0 d 10 100 m 210 100 l B Q");
    assert_eq!(graphic_paints_in_rect(&doc, 0, 0, [0.0, 0.0], [50.0, 99.0, 60.0, 101.0]).unwrap(), Some(false));
    assert_eq!(graphic_paints_in_rect(&doc, 0, 0, [0.0, 0.0], [12.0, 99.0, 18.0, 101.0]).unwrap(), Some(true));
}

/// A rectangle with round corners, closed explicitly: its last point repeats its first.
fn rounded(x: f64, y: f64, w: f64, h: f64, r: f64) -> String {
    let k = r * 0.5523;
    let (x1, y1) = (x + w, y + h);
    format!(
        "{a} {y} m {b} {y} l {bk} {y} {x1} {ck} {x1} {c} c {x1} {d} l {x1} {dk} {bk} {y1} {b} {y1} c {a} {y1} l {ak} {y1} {x} {dk} {x} {d} c {x} {c} l {x} {ck} {ak} {y} {a} {y} c h ",
        a = x + r,
        ak = x + r - k,
        b = x1 - r,
        bk = x1 - r + k,
        c = y + r,
        ck = y + r - k,
        d = y1 - r,
        dk = y1 - r + k,
    )
}

/// Small curved drawings are cheap to bound: a page of rounded boxes and two-part even-odd icons
/// must not use up the clip work budget, which leaves every graphic unlisted.
#[test]
fn many_curved_icons_and_rounded_boxes_stay_listed() {
    let mut ops = String::new();
    for i in 0..40 {
        let x = 20.0 + f64::from(i % 10) * 50.0;
        let y = 100.0 + f64::from(i / 10) * 60.0;
        ops += &rounded(x, y, 30.0, 20.0, 4.0);
        ops += "f ";
        ops += &rounded(x, y + 30.0, 9.0, 9.0, 2.0);
        ops += &rounded(x + 2.0, y + 32.0, 5.0, 5.0, 1.0);
        ops += "f* ";
    }
    let mut doc = text_page(&ops);
    let inventory = object_inventory(&doc, 0).unwrap();
    assert!(!inventory.graphics_omitted, "the page's graphics were left out");
    assert_eq!(page_graphics(&doc, 0).unwrap().len(), 80);
    resize_graphic(&mut doc, 0, 0, [20.0, 100.0, 60.0, 124.0]).unwrap();
    let rect = page_graphics(&doc, 0).unwrap()[0].rect;
    assert!(close(rect, [20.0, 100.0, 60.0, 124.0]), "{rect:?}");
    // An icon bounded by the early pass still resizes to the box asked for.
    resize_graphic(&mut doc, 0, 1, [20.0, 130.0, 38.0, 148.0]).unwrap();
    let rect = page_graphics(&doc, 0).unwrap()[1].rect;
    assert!(close(rect, [20.0, 130.0, 38.0, 148.0]), "{rect:?}");
}

#[test]
fn detailed_curved_fills_do_not_use_up_the_page_budget() {
    // Outlines of many small curves whose extremes fall inside a curve, so their bounds need
    // the finer flattenings: comparing every edge with every other one ran out of work.
    let k = 0.552_284_75;
    let mut content = String::from("0 g\n");
    for path in 0..30 {
        for ring in 0..40 {
            let (cx, cy, r) = (f64::from(ring) * 9.0 + 20.0, f64::from(ring) * 9.0 + f64::from(path) * 4.0 + 20.0, 4.0);
            // A circle turned by 45 degrees.
            let at = |x: f64, y: f64| {
                let c = std::f64::consts::FRAC_1_SQRT_2;
                format!("{:.4} {:.4}", cx + r * c * (x - y), cy + r * c * (x + y))
            };
            content.push_str(&format!("{} m\n", at(1.0, 0.0)));
            for [a, b, end] in [
                [(1.0, k), (k, 1.0), (0.0, 1.0)],
                [(-k, 1.0), (-1.0, k), (-1.0, 0.0)],
                [(-1.0, -k), (-k, -1.0), (0.0, -1.0)],
                [(k, -1.0), (1.0, -k), (1.0, 0.0)],
            ] {
                content.push_str(&format!("{} {} {} c\n", at(a.0, a.1), at(b.0, b.1), at(end.0, end.1)));
            }
        }
        content.push_str("f\n");
    }
    let doc = text_page(&content);
    assert_eq!(page_graphics(&doc, 0).expect("the page's graphics are listed").len(), 30);
}

#[test]
fn a_clip_that_cuts_nothing_does_not_stop_a_resize() {
    // A rounded clip far larger than the artwork inside it.
    let content = "q 10 100 m 10 10 300 10 300 100 c 300 390 l 10 390 l h W n \
                   q 0 g 100 150 20 20 re f Q Q";
    let mut doc = text_page(content);
    resize_graphic(&mut doc, 0, 0, [100.0, 150.0, 140.0, 190.0]).expect("the clip holds both boxes");
    assert_eq!(page_graphics(&doc, 0).unwrap()[0].rect, [100.0, 150.0, 140.0, 190.0]);
    // A box that the same clip would cut is still refused.
    let mut doc = text_page(content);
    let err = resize_graphic(&mut doc, 0, 0, [100.0, 20.0, 140.0, 190.0]).unwrap_err().to_string();
    assert!(err.contains("a clip on this page"), "{err}");
}

#[test]
fn more_than_a_thousand_objects_move_together() {
    let content: String = (0..1200).map(|i| format!("q {} {} 2 2 re f Q\n", 10 + (i % 60) * 5, 10 + (i / 60) * 5)).collect();
    let mut doc = text_page(&content);
    let targets: Vec<_> = editable_objects(&doc, 0).unwrap().iter().map(|o| o.target).collect();
    assert_eq!(targets.len(), 1200);
    let before = page_graphics(&doc, 0).unwrap();
    move_objects(&mut doc, 0, &targets, [3.0, 4.0]).expect("every object moves");
    assert_eq!(page_graphics(&doc, 0).unwrap()[1199].rect[0], before[1199].rect[0] + 3.0);
}

/// 518.199 - 210 is 308.19899999999996: the sliver between it and 308.199 is rounding, not a
/// band of the fill, and must not hide the page's graphics.
#[test]
fn a_rounding_sliver_between_edge_heights_does_not_hide_the_graphics() {
    let doc = text_page("33.9102 518.199 m 45 518.199 l 65.3906 308.199 l 54.3008 308.199 l h 0 518.199 32.6992 -210 re f");
    assert_eq!(page_graphics(&doc, 0).unwrap().len(), 1);
}
