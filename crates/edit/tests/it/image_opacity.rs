//! Opacity of one page image or placed form: what renders, what `image_opacities` reads back, and
//! how it lives with the other image edits.

use std::sync::Arc;

use pdfcraft_cos::{Document, Object, SaveOptions, write_incremental};
use pdfcraft_edit::{ArrangeOrder, ImageChange, ObjectKind, ObjectTarget, change_image, image_opacities, move_objects, page_images, rect_to_rect};

/// A 200 × 100 page: a black picture /Im0 on the left half and a black form /Fm0 on the right
/// half, drawn by `content`; `extra` adds entries to the page's `/ExtGState`.
fn page(content: &str, extra: &str) -> Document {
    pages_streams(&[content], None, extra)
}

/// [`page`] with its content in several streams; the one at `broken`, if any, claims a filter its
/// data doesn't decode with.
fn pages_streams(contents: &[&str], broken: Option<usize>, extra: &str) -> Document {
    pages_with_form(contents, broken, extra, "0 g 0 0 100 100 re f")
}

/// [`pages_streams`] with `form` as the content of the placed artwork `/Fm0`.
fn pages_with_form(contents: &[&str], broken: Option<usize>, extra: &str, form: &str) -> Document {
    let refs: Vec<String> = (0..contents.len()).map(|i| format!("{} 0 R", i + 6)).collect();
    let mut objs = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents [{}] /Resources << /XObject << /Im0 4 0 R /Fm0 5 0 R >> /ExtGState << /Half << /Type /ExtGState /ca 0.5 /CA 0.5 >> {extra} >> >> >>",
            refs.join(" ")
        ),
        "<< /Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 /Length 1 >>\nstream\n\u{0}\nendstream"
            .into(),
        format!("<< /Type /XObject /Subtype /Form /BBox [0 0 100 100] /Length {} >>\nstream\n{form}\nendstream", form.len()),
    ];
    for (i, content) in contents.iter().enumerate() {
        let filter = if broken == Some(i) { " /Filter /FlateDecode" } else { "" };
        objs.push(format!("<< /Length {}{filter} >>\nstream\n{content}\nendstream", content.len()));
    }
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offs = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offs.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let x = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offs {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{x}\n%%EOF\n", objs.len() + 1).as_bytes());
    Document::open(Arc::new(out)).unwrap()
}

const BOTH: &str = "q 100 0 0 100 0 0 cm /Im0 Do Q q 1 0 0 1 100 0 cm /Fm0 Do Q";

/// The grey level (red channel) at user-space point (x, y) of the page rendered at 72 dpi.
fn grey(doc: &Document, x: u32, y: u32) -> u8 {
    let bytes = write_incremental(doc, &SaveOptions::default()).unwrap();
    let mut renderer = pdfcraft_render::PageRenderer::new(Arc::new(bytes), pdfcraft_render::RenderConfig::default());
    let page =
        renderer.render(pdfcraft_render::RenderRequest { page: 0, kind: pdfcraft_render::RequestKind::Pixels, scale: 1.0, ..Default::default() });
    page.rgba[(((100 - y) * page.width + x) * 4) as usize]
}

/// How many times each of `ops` appears as an operator in page 1's content.
fn count(doc: &Document, ops: &[&str]) -> Vec<usize> {
    let p = pdfcraft_model::pages(doc).swap_remove(0);
    let refs = match &*doc.resolve(p.dict.get(b"Contents").unwrap()) {
        Object::Array(a) => a.iter().filter_map(Object::as_ref).collect(),
        _ => p.dict.get(b"Contents").and_then(Object::as_ref).into_iter().collect::<Vec<_>>(),
    };
    let mut text = String::new();
    for r in refs {
        if let Object::Stream(s) = &*doc.get(r) {
            text.push_str(&String::from_utf8_lossy(&s.decoded().unwrap()));
            text.push(' ');
        }
    }
    let words: Vec<&str> = text.split_whitespace().collect();
    ops.iter().map(|op| words.iter().filter(|w| *w == op).count()).collect()
}

fn opacity(doc: &mut Document, index: usize, alpha: f64) {
    change_image(doc, 0, index, &ImageChange::Opacity(alpha)).unwrap();
}

#[test]
fn a_picture_set_to_half_opacity_lets_the_paper_show_through_and_reads_back() {
    let mut doc = page(BOTH, "");
    assert!(grey(&doc, 50, 50) < 20, "the picture starts black");
    opacity(&mut doc, 0, 0.5);
    let half = grey(&doc, 50, 50);
    assert!((100..160).contains(&half), "half-transparent black over white is mid grey, got {half}");
    assert!(grey(&doc, 150, 50) < 20, "the form beside it is not changed");
    let read = image_opacities(&doc, 0).unwrap();
    assert!((read[0] - 0.5).abs() < 1e-6 && (read[1] - 1.0).abs() < 1e-6, "{read:?}");
}

#[test]
fn setting_opacity_again_replaces_it_instead_of_stacking() {
    let mut doc = page(BOTH, "");
    let plain = count(&doc, &["q", "Q"]);
    opacity(&mut doc, 0, 0.5);
    assert!(change_image(&mut doc, 0, 0, &ImageChange::Opacity(0.5)).is_err(), "already at 50%: nothing to change");
    opacity(&mut doc, 0, 0.25);
    opacity(&mut doc, 0, 0.75);
    let three = grey(&doc, 50, 50);
    assert!((30..100).contains(&three), "the last value set is the one drawn, got {three}");
    assert_eq!(count(&doc, &["gs"]), [1], "one graphics state, not one per change");
    opacity(&mut doc, 0, 1.0);
    assert!(grey(&doc, 50, 50) < 20, "100% makes it opaque again");
    assert_eq!(count(&doc, &["gs"]), [0], "and takes our state away");
    opacity(&mut doc, 0, 0.5);
    opacity(&mut doc, 0, 1.0);
    assert_eq!(count(&doc, &["q", "Q", "gs"]), [plain[0], plain[1], 0], "no wrappers pile up: the page is as it was");
    assert!((image_opacities(&doc, 0).unwrap()[0] - 1.0).abs() < 1e-6);
    assert!(change_image(&mut doc, 0, 0, &ImageChange::Opacity(1.0)).is_err(), "already opaque: nothing to change");
}

#[test]
fn placed_artwork_takes_the_opacity() {
    let mut doc = page(BOTH, "");
    opacity(&mut doc, 1, 0.25);
    let light = grey(&doc, 150, 50);
    assert!(light > 160, "a quarter-opaque black form is light grey, got {light}");
    assert!(grey(&doc, 50, 50) < 20, "the picture beside it is not changed");
}

#[test]
fn full_opacity_overrides_an_inherited_translucent_state() {
    let mut doc = page("/Half gs q 100 0 0 100 0 0 cm /Im0 Do Q q 1 0 0 1 100 0 cm /Fm0 Do Q", "");
    assert!((image_opacities(&doc, 0).unwrap()[0] - 0.5).abs() < 1e-6, "the page draws it at 50%");
    opacity(&mut doc, 0, 1.0);
    assert!(grey(&doc, 50, 50) < 20, "set to 100%, it is opaque though the page state is 50%");
    assert!(grey(&doc, 150, 50) > 100, "the form after it keeps the page's 50%");
}

#[test]
fn the_opacity_survives_moving_and_arranging_the_picture() {
    let mut doc = page(BOTH, "");
    opacity(&mut doc, 0, 0.5);
    let r = page_images(&doc, 0).unwrap()[0].rect;
    change_image(&mut doc, 0, 0, &ImageChange::Transform(rect_to_rect(r, [10.0, 10.0, 60.0, 60.0]))).unwrap();
    let moved = grey(&doc, 30, 30);
    assert!((100..160).contains(&moved), "still half-transparent after the move, got {moved}");
    change_image(&mut doc, 0, 0, &ImageChange::Arrange(ArrangeOrder::BringToFront)).unwrap();
    let front = page_images(&doc, 0).unwrap();
    let picture = front.iter().position(|i| !i.is_form).unwrap();
    assert!((image_opacities(&doc, 0).unwrap()[picture] - 0.5).abs() < 1e-6, "arranged, it keeps its opacity");
}

#[test]
fn a_name_taken_by_another_state_is_not_overwritten() {
    let mut doc = page(BOTH, "/PCAlpha500 << /Type /ExtGState /ca 0.9 /BM /Multiply >>");
    opacity(&mut doc, 0, 0.5);
    let half = grey(&doc, 50, 50);
    assert!((100..160).contains(&half), "the new state is used, got {half}");
    let p = pdfcraft_model::pages(&doc).into_iter().next().unwrap();
    let res = doc.resolve(p.dict.get(b"Resources").unwrap()).as_dict().cloned().unwrap();
    let states = doc.resolve(res.get(b"ExtGState").unwrap()).as_dict().cloned().unwrap();
    let kept = doc.resolve(states.get(b"PCAlpha500").unwrap()).as_dict().cloned().unwrap();
    assert!(kept.get(b"BM").is_some(), "the state already there keeps its blend mode");
}

#[test]
fn the_last_thing_on_the_page_gets_a_closed_scope() {
    // The form is the page's last operator, with no `Q` after it.
    let mut doc = page("q 100 0 0 100 0 0 cm /Im0 Do Q 1 0 0 1 100 0 cm /Fm0 Do", "");
    opacity(&mut doc, 1, 0.5);
    let half = grey(&doc, 150, 50);
    assert!((100..160).contains(&half), "the form is half transparent, got {half}");
    let [q, big_q] = count(&doc, &["q", "Q"])[..] else { unreachable!() };
    assert_eq!(q, big_q, "every q is closed");
    opacity(&mut doc, 1, 0.25);
    assert_eq!(count(&doc, &["gs"]), [1], "its own scope is found and replaced");
    assert!(grey(&doc, 50, 50) < 20, "the picture before it is not changed");
}

#[test]
fn opacity_outside_zero_to_one_is_refused() {
    let mut doc = page(BOTH, "");
    for bad in [f64::NAN, f64::INFINITY, -0.1, 1.5] {
        assert!(change_image(&mut doc, 0, 0, &ImageChange::Opacity(bad)).is_err(), "{bad} must be refused");
    }
    assert!(grey(&doc, 50, 50) < 20, "nothing changed");
}

#[test]
fn a_state_with_other_parameters_is_not_reused() {
    let mut doc = page(BOTH, "/PCAlpha500 << /Type /ExtGState /CA 0.5 /ca 0.5 /LW 10 >>");
    opacity(&mut doc, 0, 0.5);
    let p = pdfcraft_model::pages(&doc).into_iter().next().unwrap();
    let res = doc.resolve(p.dict.get(b"Resources").unwrap()).as_dict().cloned().unwrap();
    let states = doc.resolve(res.get(b"ExtGState").unwrap()).as_dict().cloned().unwrap();
    let kept = doc.resolve(states.get(b"PCAlpha500").unwrap()).as_dict().cloned().unwrap();
    assert!(kept.get(b"LW").is_some(), "the state with the same opacity keeps its line width");
    assert!((image_opacities(&doc, 0).unwrap()[0] - 0.5).abs() < 1e-6);
}

/// A scope that looks like ours but whose state also sets a blend mode is
/// the author's: changing the opacity neither replaces nor removes that state.
#[test]
fn a_scope_whose_state_sets_more_than_opacity_is_not_taken_for_ours() {
    let content = "q /PCAlpha500 gs 100 0 0 100 0 0 cm /Im0 Do Q q 1 0 0 1 100 0 cm /Fm0 Do Q";
    let states = "/PCAlpha500 << /Type /ExtGState /CA 0.5 /ca 0.5 /BM /Multiply >>";
    for alpha in [0.25, 1.0] {
        let mut doc = page(content, states);
        opacity(&mut doc, 0, alpha);
        assert_eq!(count(&doc, &["/PCAlpha500"]), [1], "at {alpha}, the author's state is still drawn");
        let read = image_opacities(&doc, 0).unwrap()[0];
        assert!((read - alpha).abs() < 1e-6, "the picture is drawn at the value set, got {read}");
    }
}

#[test]
fn a_scope_whose_state_is_overridden_before_the_picture_is_not_reused() {
    let content = "q /PCAlpha500 gs /Half gs 100 0 0 100 0 0 cm /Im0 Do Q q 1 0 0 1 100 0 cm /Fm0 Do Q";
    let mut doc = page(content, "/PCAlpha500 << /Type /ExtGState /CA 0.9 /ca 0.9 >>");
    assert!((image_opacities(&doc, 0).unwrap()[0] - 0.5).abs() < 1e-6, "the later state is the one in effect");
    opacity(&mut doc, 0, 0.25);
    let read = image_opacities(&doc, 0).unwrap()[0];
    assert!((read - 0.25).abs() < 1e-6, "the picture is drawn at the value set, got {read}");
}

#[test]
fn a_scope_that_closes_after_unread_content_is_not_reused() {
    let open = "q /PCAlpha500 gs 100 0 0 100 0 0 cm /Im0 Do";
    let close = "Q q 1 0 0 1 100 0 cm /Fm0 Do Q";
    let states = "/PCAlpha500 << /Type /ExtGState /CA 0.5 /ca 0.5 >>";
    let mut doc = pages_streams(&[open, "not flate data", close], Some(1), states);
    opacity(&mut doc, 0, 0.25);
    assert_eq!(count(&doc, &["/PCAlpha500"]), [1], "the state the unread content draws under stays");
    assert!((image_opacities(&doc, 0).unwrap()[0] - 0.25).abs() < 1e-6);
}

/// Under hundreds of nested saves an empty `q Q` restores the opacity set inside them, so the
/// picture after it is read at the 50% it is drawn with; nested past the depth the page's
/// images are listed to, both are refused alike.
#[test]
fn the_opacity_is_read_back_under_deeply_nested_saves() {
    let content = format!("{}/Half gs q Q q 100 0 0 100 0 0 cm /Im0 Do Q {}", "q ".repeat(300), "Q ".repeat(300));
    let doc = page(&content, "");
    assert!((image_opacities(&doc, 0).unwrap()[0] - 0.5).abs() < 1e-6, "the page draws it at 50%");

    let content = format!("{}100 0 0 100 0 0 cm /Im0 Do {}", "q ".repeat(4097), "Q ".repeat(4097));
    let doc = page(&content, "");
    assert!(page_images(&doc, 0).is_err() && image_opacities(&doc, 0).is_err());
}

#[test]
fn a_nested_scope_drawing_over_an_outer_one_is_the_one_changed() {
    let content = "q /PCAlpha500 gs q /PCAlpha250 gs 100 0 0 100 0 0 cm /Im0 Do Q Q q 1 0 0 1 100 0 cm /Fm0 Do Q";
    let states = "/PCAlpha500 << /Type /ExtGState /CA 0.5 /ca 0.5 >> /PCAlpha250 << /Type /ExtGState /CA 0.25 /ca 0.25 >>";
    let mut doc = page(content, states);
    assert!((image_opacities(&doc, 0).unwrap()[0] - 0.25).abs() < 1e-6, "the inner state is the one in effect");
    opacity(&mut doc, 0, 0.75);
    let read = image_opacities(&doc, 0).unwrap()[0];
    assert!((read - 0.75).abs() < 1e-6, "the picture is drawn at the value set, got {read}");
}

/// A form whose own `gs` sets the opacity replaces the one set around it, so the edit is refused
/// rather than reported done while the artwork still draws opaque.
#[test]
fn artwork_that_sets_its_own_opacity_is_refused() {
    let opaque = "/Opaque << /Type /ExtGState /CA 1 /ca 1 >>";
    let mut doc = pages_with_form(&[BOTH], None, opaque, "/Opaque gs 0 g 0 0 100 100 re f");
    assert!(change_image(&mut doc, 0, 1, &ImageChange::Opacity(0.25)).is_err());
    assert!(grey(&doc, 150, 50) < 20, "the artwork is drawn as it was");

    // The same when the form's `/Subtype` is a reference to the name (#10134).
    let mut doc = pages_with_form(&[BOTH], None, opaque, "/Opaque gs 0 g 0 0 100 100 re f");
    let form = doc.add(Object::name("Form"));
    doc.update_dict(pdfcraft_cos::ObjRef { num: 5, generation: 0 }, |d| d.set(b"Subtype".to_vec(), Object::Ref(form))).unwrap();
    assert!(change_image(&mut doc, 0, 1, &ImageChange::Opacity(0.25)).is_err(), "/Subtype by reference");
}

/// A new scope at the deepest nesting the page's images are listed to would leave the page
/// unreadable to the next image edit, so it is refused; one level less still takes it.
#[test]
fn a_new_scope_past_the_nesting_limit_is_refused() {
    let at = |n: usize| format!("{}100 0 0 100 0 0 cm /Im0 Do {}", "q ".repeat(n), "Q ".repeat(n));
    let mut doc = page(&at(4096), "");
    assert!(change_image(&mut doc, 0, 0, &ImageChange::Opacity(0.5)).is_err());
    assert!(page_images(&doc, 0).is_ok() && image_opacities(&doc, 0).is_ok(), "the page is left readable");

    let mut doc = page(&at(4095), "");
    opacity(&mut doc, 0, 0.5);
    assert!((image_opacities(&doc, 0).unwrap()[0] - 0.5).abs() < 1e-6);
}

/// Artwork whose compressed content breaks off is refused: the part that decodes may not hold
/// the `gs` that sets its own opacity.
#[test]
fn artwork_whose_content_breaks_off_is_refused() {
    let mut form: String = (0..4000u32).map(|i| format!("{} {} m {} {} l S\n", i % 97, i * 31 % 101, i * 17 % 89, i * 13 % 103)).collect();
    form.push_str("/Opaque gs 0 g 0 0 100 100 re f\n");
    let mut doc = page(BOTH, "/Opaque << /Type /ExtGState /CA 1 /ca 1 >>");
    let mut s = pdfcraft_cos::Stream::flate(pdfcraft_cos::Dict::new(), form.as_bytes());
    s.dict.set(b"Subtype".to_vec(), Object::name("Form"));
    s.dict.set(b"BBox".to_vec(), Object::Array(vec![0.into(), 0.into(), 100.into(), 100.into()]));
    let raw = s.raw.to_vec();
    let cut = pdfcraft_cos::Stream::from_raw(s.dict.clone(), raw.get(..raw.len() / 2).unwrap().to_vec());
    doc.set(pdfcraft_cos::ObjRef { num: 5, generation: 0 }, Object::Stream(cut));
    assert!(change_image(&mut doc, 0, 1, &ImageChange::Opacity(0.25)).is_err());
}

/// A second picture set to an opacity only close to the first one's gets a state of its own, so
/// the first keeps exactly the value it was given.
#[test]
fn a_close_but_different_opacity_does_not_change_the_other_picture() {
    let mut doc = page(BOTH, "");
    opacity(&mut doc, 0, 0.5);
    opacity(&mut doc, 1, 0.500_000_5);
    let read = image_opacities(&doc, 0).unwrap();
    assert!((read[0] - 0.5).abs() < 1e-9 && (read[1] - 0.500_000_5).abs() < 1e-9, "{read:?}");
}

#[test]
fn a_clipped_picture_moves_with_its_clip_after_its_opacity_is_set() {
    let mut doc = page("q 0 0 50 50 re W n 100 0 0 100 0 0 cm /Im0 Do Q", "");
    opacity(&mut doc, 0, 0.5);
    assert!(grey(&doc, 25, 25) > 100, "the picture shows through the clip before the move");
    move_objects(&mut doc, 0, &[ObjectTarget { kind: ObjectKind::Image, index: 0 }], [100.0, 0.0]).unwrap();
    let (inside, behind) = (grey(&doc, 125, 25), grey(&doc, 25, 25));
    assert!((100..160).contains(&inside), "the clip stayed behind and cut the picture off, got {inside}");
    assert!(behind > 240, "the old place still shows the picture, got {behind}");
    assert!(grey(&doc, 175, 75) > 240, "the picture shows outside its own clip");
}

#[test]
fn a_state_set_before_deep_nesting_holds_through_it() {
    let deep = format!("q /Half gs {}{}q 100 0 0 100 0 0 cm /Im0 Do Q Q q 1 0 0 1 100 0 cm /Fm0 Do Q", "q ".repeat(300), "Q ".repeat(300));
    let doc = page(&deep, "");
    let read = image_opacities(&doc, 0).unwrap();
    assert!((read[0] - 0.5).abs() < 1e-6, "the picture is still inside the 50% scope: {read:?}");
    assert!((read[1] - 1.0).abs() < 1e-6, "the form after it is outside: {read:?}");
}

#[test]
fn a_state_set_inside_deep_nesting_ends_at_its_own_restore() {
    let deep = format!("{}/Half gs Q q 100 0 0 100 0 0 cm /Im0 Do Q {}", "q ".repeat(300), "Q ".repeat(299));
    let read = image_opacities(&page(&deep, ""), 0).unwrap();
    assert!((read[0] - 1.0).abs() < 1e-6, "the 50% state ends at the Q after it, before the picture: {read:?}");
}

/// The picture drawn at 50%, then 4097 `q` left open at the end of the page: one more than the
/// opacity reader follows, while the image reader still lists the picture.
fn past_the_depth_limit() -> Document {
    page(&format!("q /Half gs q 100 0 0 100 0 0 cm /Im0 Do Q Q q 1 0 0 1 100 0 cm /Fm0 Do Q {}", "q ".repeat(4097)), "")
}

#[test]
fn opacity_past_the_depth_limit_is_not_read() {
    let doc = past_the_depth_limit();
    assert_eq!(page_images(&doc, 0).unwrap().len(), 2, "the images are still listed");
    assert!(image_opacities(&doc, 0).is_err(), "the opacity is unknown, not guessed");
}

#[test]
fn opacity_past_the_depth_limit_is_refused_before_the_value_is_compared() {
    let mut doc = past_the_depth_limit();
    for alpha in [0.5, 0.25] {
        let err = change_image(&mut doc, 0, 0, &ImageChange::Opacity(alpha)).unwrap_err().to_string();
        assert!(err.contains("nested"), "{alpha}: refused for the nesting, not the value: {err}");
    }
    assert_eq!(count(&doc, &["gs"]), [1], "the page is not changed");
}
