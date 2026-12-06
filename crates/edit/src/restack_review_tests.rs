//! Regression tests for the review of restacking, vector graphics edits and reflow.

use super::*;

/// The operators of a page's streams, joined as a renderer joins them.
fn page_ops(doc: &Document) -> Vec<pdfcraft_content::Op> {
    pdfcraft_content::parse(streams(doc, 0).join(" ").as_bytes()).ops
}

/// A page whose `/Contents` lists `parts` as separate streams. A part with a filter name is a
/// stream that filter makes unreadable.
fn entries_page(parts: &[(&str, Option<&str>)]) -> Document {
    let mut doc = Document::new_empty();
    let pages = doc.get(doc.root().unwrap()).as_dict().unwrap().reference(b"Pages").unwrap();
    let entries = parts
        .iter()
        .map(|(data, filter)| {
            let mut dict = Dict::new();
            if let Some(filter) = filter {
                dict.set(b"Filter".to_vec(), Object::name(filter));
            }
            Object::Ref(doc.add(Object::Stream(Stream::from_raw(dict, data.as_bytes().to_vec()))))
        })
        .collect();
    let mut page = Dict::new();
    page.set(b"Type".to_vec(), Object::name("Page"));
    page.set(b"Parent".to_vec(), Object::Ref(pages));
    page.set(b"MediaBox".to_vec(), Object::Array(vec![0.into(), 0.into(), 600.into(), 800.into()]));
    page.set(b"Contents".to_vec(), Object::Array(entries));
    let page = doc.add(page);
    doc.update_dict(pages, |d| {
        d.set(b"Kids".to_vec(), Object::Array(vec![Object::Ref(page)]));
        d.set(b"Count".to_vec(), Object::Int(1));
    })
    .unwrap();
    doc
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

/// The depth of marked content before operator `at`.
fn marked_before(ops: &[pdfcraft_content::Op], at: usize) -> usize {
    ops.iter().take(at).fold(0usize, |d, op| {
        if op.is("BDC") || op.is("BMC") {
            d + 1
        } else if op.is("EMC") {
            d.saturating_sub(1)
        } else {
            d
        }
    })
}

fn position(ops: &[pdfcraft_content::Op], keyword: &str, first_operand: f64) -> usize {
    ops.iter()
        .position(|op| op.is(keyword) && op.operands.first().and_then(Object::as_f64) == Some(first_operand))
        .unwrap_or_else(|| panic!("no `{keyword}` starting {first_operand}"))
}

/// An unreadable stream is kept where it is, and nothing is drawn after it from the outside.
#[test]
fn restacking_keeps_a_stream_that_does_not_decode_and_refuses_to_pass_it() {
    let mut doc = entries_page(&[("q 0 0 10 10 re f Q q 20 0 10 10 re f Q", None), ("secret", Some("NoSuchDecode"))]);
    let list = |doc: &Document| -> Vec<Object> {
        let page = &pdfcraft_model::pages(doc)[0];
        match page.dict.get(b"Contents").map(|c| doc.resolve(c)).as_deref() {
            Some(Object::Array(a)) => a.clone(),
            _ => Vec::new(),
        }
    };
    let hidden = list(&doc)[1].clone();
    // Sent to the back, the second square goes before everything: the stream it can't read stays.
    assert!(restack_object(&mut doc, 0, graphic(1), Restack::Back).unwrap());
    let after = list(&doc);
    assert!(after.contains(&hidden), "the unreadable stream was dropped: {after:?}");
    assert_eq!(after.last(), Some(&hidden), "it is still drawn last");
    // Sent to the front, it would be drawn after what can't be read: refused, nothing changes.
    let before = bytes(&doc);
    assert!(restack_object(&mut doc, 0, graphic(0), Restack::Front).is_err());
    assert_eq!(bytes(&doc), before);
}

/// Content streams are joined by a separator: `re f` and `q` from two streams must not become `re fq`.
#[test]
fn restacking_separates_the_streams_it_joins() {
    let mut doc = entries_page(&[("q 0 0 10 10 re f Q", None), ("q 20 0 10 10 re f Q", None), ("q 40 0 10 10 re f Q", None)]);
    restack_object(&mut doc, 0, graphic(1), Restack::Front).unwrap();
    for stream in streams(&doc, 0) {
        assert!(!stream.contains("Qq"), "tokens ran together: {stream:?}");
    }
    let ops = page_ops(&doc);
    assert_eq!(ops.iter().filter(|op| op.is("q")).count(), ops.iter().filter(|op| op.is("Q")).count());
    let squares: Vec<f64> = ops.iter().filter(|op| op.is("re")).filter_map(|op| op.operands.first().and_then(Object::as_f64)).collect();
    assert_eq!(squares, [0.0, 40.0, 20.0]);
}

/// A colour set with a colour space keeps its space when its object moves out of a shared scope.
#[test]
fn restacking_restates_the_colour_space_before_the_colour() {
    for (setup, space) in [
        ("/DeviceRGB cs 1 0 0 sc 0 1 0 sc", "DeviceRGB"),
        ("1 0 0 rg 0 0 1 sc", "DeviceRGB"),
        ("/Pattern cs /P1 scn", "Pattern"),
        ("/Cs1 cs 0.5 sc", "Cs1"),
    ] {
        let mut doc = text_page(&format!("{setup} 0 0 10 10 re f BT /F1 12 Tf 50 600 Td (T) Tj ET 20 0 10 10 re f"));
        restack_object(&mut doc, 0, graphic(0), Restack::Front).unwrap();
        let ops = page_ops(&doc);
        let moved = ops.iter().rposition(|op| op.is("re") && op.operands.first().and_then(Object::as_f64) == Some(0.0)).unwrap();
        let cs = ops[..moved].iter().rposition(|op| op.is("cs") && op.operands.first().and_then(Object::as_name) == Some(space.as_bytes()));
        let colour = ops[..moved].iter().rposition(|op| op.is("sc") || op.is("scn"));
        assert!(cs.is_some() && colour.is_some() && cs < colour, "{setup}: the space comes before its colour: {:?}", &ops[..moved]);
    }
}

/// A clip the moved object was drawn under goes with it.
#[test]
fn restacking_out_of_a_shared_scope_keeps_the_clip() {
    for content in [
        "q 0 0 50 50 re W n BT /F1 12 Tf 10 10 Td (T) Tj ET 0 0 100 100 re f Q 300 300 5 5 re f",
        "q 2 0 0 2 0 0 cm 0 0 30 30 re W n BT /F1 6 Tf 5 5 Td (T) Tj ET 0 0 100 100 re f Q 300 300 5 5 re f",
    ] {
        let mut doc = text_page(content);
        let before = review_state_raster(&reopen(&doc));
        let wide = page_graphics(&doc, 0).unwrap().iter().position(|g| g.rect[2] - g.rect[0] > 40.0).unwrap();
        restack_object(&mut doc, 0, graphic(wide), Restack::Front).unwrap();
        assert_eq!(review_state_raster(&reopen(&doc)), before, "the clip was lost: {content}");
    }
}

/// A clip made by text can't be restated: refused, nothing changes.
#[test]
fn restacking_under_a_text_clip_is_refused() {
    let mut doc = text_page("q BT /F1 40 Tf 7 Tr 50 600 Td (Clip) Tj ET 0 0 100 800 re f 0 0 5 5 re f Q 300 300 5 5 re f");
    let before = bytes(&doc);
    let target = graphic(page_graphics(&doc, 0).unwrap().iter().position(|g| g.rect[3] - g.rect[1] > 500.0).unwrap());
    assert!(restack_object(&mut doc, 0, target, Restack::Front).is_err());
    assert_eq!(bytes(&doc), before);
}

/// Two paragraphs sharing one text object block only themselves.
#[test]
fn a_shared_text_object_blocks_its_paragraphs_not_the_page() {
    let content = "BT /F1 12 Tf 50 600 Td (One) Tj 0 -200 Td (Two) Tj ET q 100 100 20 20 re f Q";
    let mut doc = text_page(content);
    assert_eq!(editable_objects(&doc, 0).unwrap().len(), 3);
    restack_object(&mut doc, 0, graphic(0), Restack::Back).unwrap();
    let doc2 = reopen(&doc);
    let text = |d: &Document| text::text_lines(d, 0).unwrap().into_iter().map(|l| l.text).collect::<Vec<_>>();
    assert_eq!(text(&doc2), ["One", "Two"]);
    restack_object(&mut doc, 0, graphic(0), Restack::Front).unwrap();
    let before = bytes(&doc);
    let paragraph = |index| ObjectTarget { kind: ObjectKind::Text, index };
    for index in 0..2 {
        let err = restack_object(&mut doc, 0, paragraph(index), Restack::Front).unwrap_err().to_string();
        assert!(err.contains("shares its text object"), "{err}");
    }
    // One level down would have to pass the paragraph sharing the object.
    assert!(restack_object(&mut doc, 0, graphic(0), Restack::Backward).is_err());
    assert_eq!(bytes(&doc), before);
}

/// The number of scopes is not a limit: five thousand icons side by side restack.
#[test]
fn many_sequential_scopes_restack() {
    let content = (0..5_000).map(|i| format!("q {} 0 10 10 re f Q ", i % 500)).collect::<String>();
    let mut doc = text_page(&content);
    assert!(restack_object(&mut doc, 0, graphic(0), Restack::Front).unwrap());
    let ops = page_ops(&doc);
    assert_eq!(ops.iter().filter(|op| op.is("q")).count(), ops.iter().filter(|op| op.is("Q")).count());
}

/// A `q` that is never closed is not moved whole: the wrapper's own `Q` would close it.
#[test]
fn restacking_an_object_in_an_unclosed_scope_keeps_the_following_state() {
    let mut doc = text_page("q 0 0 10 10 re f Q q 20 0 m 30 10 l S");
    assert_eq!(page_graphics(&doc, 0).unwrap().len(), 2);
    restack_object(&mut doc, 0, graphic(1), Restack::Back).unwrap();
    let ops = page_ops(&doc);
    assert_eq!(depth_before(&ops, position(&ops, "re", 0.0)), 1, "only the icon's own q is open: the unclosed one swallowed it");
    assert_eq!(final_depth(&ops), 1, "the page's own unclosed q is still there");
    assert_eq!(ops.iter().filter(|op| op.is("S")).count(), 1);
}

/// A paragraph moves with the tag around it, and an insertion never lands inside a sequence.
#[test]
fn restacking_keeps_marked_content_whole() {
    let mut doc = text_page("/P <</MCID 3>> BDC BT /F1 12 Tf 50 600 Td (Tagged) Tj ET EMC q 100 100 20 20 re f Q");
    restack_object(&mut doc, 0, ObjectTarget { kind: ObjectKind::Text, index: 0 }, Restack::Front).unwrap();
    let ops = page_ops(&doc);
    let shown = ops.iter().position(|op| op.is("Tj")).unwrap();
    assert_eq!(marked_before(&ops, shown), 1, "the text left its tag behind");
    assert_eq!(ops.iter().filter(|op| op.is("BDC")).count(), 1);
    assert_eq!(ops.iter().filter(|op| op.is("EMC")).count(), 1);

    // Moving below an icon inside a sequence goes below the whole sequence.
    let mut doc = text_page("/P <</MCID 1>> BDC q 0 0 10 10 re f Q q 20 0 10 10 re f Q EMC q 40 0 10 10 re f Q");
    restack_object(&mut doc, 0, graphic(2), Restack::Backward).unwrap();
    let ops = page_ops(&doc);
    assert_eq!(marked_before(&ops, position(&ops, "re", 40.0)), 0, "landed inside the sequence");
    assert_eq!(ops.iter().filter(|op| op.is("BDC")).count(), ops.iter().filter(|op| op.is("EMC")).count());
}

/// Part of an optional-content layer is not moved: its layer would show or hide it differently.
#[test]
fn restacking_part_of_an_optional_content_layer_is_refused() {
    let mut doc = text_page("/OC /X BDC 0 0 10 10 re f 20 0 10 10 re f EMC 40 0 10 10 re f");
    let before = bytes(&doc);
    assert!(restack_object(&mut doc, 0, graphic(0), Restack::Front).is_err());
    assert_eq!(bytes(&doc), before);
    // The whole layer, as the only paint in it, moves with its tag.
    let mut doc = text_page("/OC /X BDC 0 0 10 10 re f EMC 40 0 10 10 re f");
    restack_object(&mut doc, 0, graphic(0), Restack::Front).unwrap();
    let ops = page_ops(&doc);
    assert_eq!(marked_before(&ops, position(&ops, "re", 0.0)), 1);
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
    for ((text, rect), (text2, rect2)) in before.iter().zip(lines(&doc)) {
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
    resize_graphic(&mut doc, 0, 0, [100.0, 100.0, 200.0, 120.0]).unwrap();
    let doc = reopen(&doc);
    let ops = page_ops(&doc);
    assert!(!ops.iter().any(|op| op.is("cm")), "a cm would scale the line: {ops:?}");
    assert!(ops.iter().any(|op| op.is("w") && op.operands.first().and_then(Object::as_f64) == Some(4.0)));
    let xs: Vec<f64> = ops.iter().filter(|op| op.is("m") || op.is("l")).filter_map(|op| op.operands.first().and_then(Object::as_f64)).collect();
    assert!(xs.iter().any(|x| (x - 200.0).abs() < 1e-6) && xs.iter().all(|x| (100.0..=200.0).contains(x)), "{xs:?}");
    assert!(close(page_graphics(&doc, 0).unwrap()[0].rect, [100.0, 100.0, 200.0, 120.0]));

    // A clip of its own can't follow a rewritten path: refused.
    let mut doc = text_page("q 10 10 200 200 re W n 5 w 20 20 50 50 re S Q");
    let before = bytes(&doc);
    assert!(resize_graphic(&mut doc, 0, 0, [20.0, 20.0, 120.0, 90.0]).is_err());
    assert_eq!(bytes(&doc), before);
}

/// Many gs operators and nested scopes are restated in one pass.
#[test]
fn restacking_under_many_graphics_states_is_quick() {
    let nest = "q ".to_string() + &"/G gs ".repeat(95);
    let content = format!("{}0 0 10 10 re f 20 0 10 10 re f", nest.repeat(1_000));
    let mut doc = text_page(&content);
    let started = std::time::Instant::now();
    let result = restack_object(&mut doc, 0, graphic(0), Restack::Front);
    assert!(started.elapsed().as_secs() < 5, "took {:?}", started.elapsed());
    if let Ok(moved) = result {
        assert!(moved);
    }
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

/// A width change keeps a typed line break.
#[test]
fn a_width_change_keeps_a_typed_break() {
    let mut doc = text_page("BT /F1 12 Tf 72 700 Td (One) Tj ET");
    text::replace_block(&mut doc, 0, 0, "One\nTwo\nThree\nfour").unwrap();
    let block = text::text_blocks(&doc, 0).unwrap().into_iter().next().unwrap();
    let width = (block.rect[2] - block.rect[0]) * 6.0;
    // A style range takes the styled path, which reflows the text it is handed.
    let style = text::BlockStyle {
        width: Some(width.max(180.0)),
        ranges: vec![text::RangeStyle {
            range: 0..3,
            family: None,
            resource: None,
            size: Some(12.0),
            color: None,
            underline: None,
            char_spacing: None,
            scale: None,
        }],
        ..Default::default()
    };
    text::rewrite_block(&mut doc, 0, 0, None, &style).unwrap();
    assert_eq!(text::text_blocks(&reopen(&doc), 0).unwrap()[0].editor_text, "One\nTwo\nThree\nfour");
}
