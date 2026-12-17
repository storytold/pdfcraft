//! #7248: added text keeps where it is drawn when its page is rotated or cropped after it was
//! added and it is restyled afterwards. Its box is listed as the page shows it now, and a restyle
//! draws it again for the view it was written for.

use super::{fixture, reopen};
use crate::*;
use pdfcraft_content::Matrix;
use pdfcraft_cos::{Document, Object};

/// The added item's stream's own matrix (`q … cm`) and its stored box, in user space.
fn drawn_at(doc: &Document, page: usize) -> [f64; 4] {
    let a = list_added(doc).into_iter().find(|a| a.page == page).expect("an added item");
    let Object::Stream(s) = &*doc.get(a.obj) else { panic!("a stream") };
    let data = s.decoded_within(1 << 20).unwrap();
    let words: Vec<&[u8]> = data.split(u8::is_ascii_whitespace).filter(|w| !w.is_empty()).take(8).collect();
    assert_eq!((words[0], words[7]), (&b"q"[..], &b"cm"[..]));
    let m: Vec<f64> = words[1..7].iter().map(|w| std::str::from_utf8(w).unwrap().parse().unwrap()).collect();
    let params = s.dict.get(b"PCAdded").and_then(Object::as_dict).unwrap();
    let r: Vec<f64> = params.get(b"Rect").and_then(Object::as_array).unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
    Matrix(m.try_into().unwrap()).bbox(r.try_into().unwrap())
}

fn close(a: [f64; 4], b: [f64; 4]) -> bool {
    a.iter().zip(b).all(|(x, y)| (x - y).abs() < 0.01)
}

fn set_on_page(doc: &mut Document, page: usize, key: &[u8], value: Object) {
    let obj = pdfcraft_model::pages(doc)[page].obj;
    doc.update_dict(obj, |d| d.set(key.to_vec(), value)).unwrap();
}

/// Adds a word to page 3 (upright, no crop), changes the page with `change`, then recolours it.
fn restyled_after(change: impl FnOnce(&mut Document)) -> (Document, [f64; 4], [f64; 4]) {
    let mut doc = fixture();
    let text = AddedText { rect: [50.0, 700.0, 250.0, 750.0], text: "POSITION".into(), size: 24.0, ..AddedText::default() };
    add_content(&mut doc, 2, &Content::Text(text)).unwrap();
    change(&mut doc);
    let mut doc = reopen(&doc);
    let before = drawn_at(&doc, 2);
    let listed = list_added(&doc).into_iter().find(|a| a.page == 2).unwrap().content;
    let Content::Text(mut t) = listed.clone() else { panic!("text") };
    t.color = [1.0, 0.0, 0.0];
    update_content(&mut doc, 2, 0, &Content::Text(t)).unwrap();
    let after = drawn_at(&doc, 2);
    let listed_after = list_added(&doc).into_iter().find(|a| a.page == 2).unwrap().content.rect();
    assert!(close(listed.rect(), listed_after), "listed box before {:?}, after {listed_after:?}", listed.rect());
    (doc, before, after)
}

#[test]
fn a_restyle_after_the_page_is_rotated_keeps_the_text_where_it_is() {
    let (doc, before, after) = restyled_after(|doc| set_on_page(doc, 2, b"Rotate", Object::Int(90)));
    assert!(close(before, after), "drawn at {before:?}, then at {after:?}");
    // Listed as the turned page shows it: inside the 800 × 600 displayed page.
    let shown = list_added(&doc).into_iter().find(|a| a.page == 2).unwrap().content.rect();
    assert!(shown.iter().all(|v| (0.0..=800.0).contains(v)), "{shown:?}");
}

#[test]
fn a_restyle_after_the_page_is_cropped_keeps_the_text_where_it_is() {
    let crop = Object::Array([30.0, 40.0, 590.0, 780.0].map(Object::Real).to_vec());
    let (_, before, after) = restyled_after(|doc| set_on_page(doc, 2, b"CropBox", crop));
    assert!(close(before, after), "drawn at {before:?}, then at {after:?}");
}

#[test]
fn a_restyle_on_an_unchanged_page_is_as_before() {
    let (_, before, after) = restyled_after(|_| {});
    assert!(close(before, after), "drawn at {before:?}, then at {after:?}");
}

/// CodeRabbit on #7278: under a large /UserUnit a crop moved by a fraction of a user unit is a
/// move of whole units on the page, so the item is listed where the page now shows it: a CropBox
/// moved 0.0005 to the right under a /UserUnit of 10000 moves it 5 units to the left.
#[test]
fn a_tiny_crop_under_a_large_user_unit_moves_the_listed_box() {
    let mut doc = fixture();
    set_on_page(&mut doc, 2, b"UserUnit", Object::Real(10_000.0));
    let text = AddedText { rect: [50.0, 700.0, 250.0, 750.0], text: "POSITION".into(), size: 24.0, ..AddedText::default() };
    add_content(&mut doc, 2, &Content::Text(text)).unwrap();
    let listed = |doc: &Document| list_added(doc).into_iter().find(|a| a.page == 2).unwrap().content.rect();
    let doc = reopen(&doc);
    let before = listed(&doc);
    let mut doc = doc;
    let media = pdfcraft_model::pages(&doc)[2].crop(&doc);
    let crop = Object::Array([media[0] + 0.0005, media[1], media[2], media[3]].map(Object::Real).to_vec());
    set_on_page(&mut doc, 2, b"CropBox", crop);
    let after = listed(&reopen(&doc));
    assert!((before[0] - after[0] - 5.0).abs() < 0.01 && (before[2] - after[2] - 5.0).abs() < 0.01, "listed at {before:?}, then at {after:?}");
}

/// eliets2 on #7278: an item that records a /UserUnit above the largest one a page can have is read
/// at that largest one, by the list and by a restyle alike, so a restyle after the page is turned
/// keeps it where the list shows it.
#[test]
fn a_recorded_user_unit_above_the_largest_is_read_alike_by_the_list_and_a_restyle() {
    let (_, before, after) = restyled_after(|doc| {
        let huge = pdfcraft_model::MAX_USER_UNIT * 2.0;
        set_on_page(doc, 2, b"UserUnit", Object::Real(huge));
        let obj = list_added(doc).into_iter().find(|a| a.page == 2).unwrap().obj;
        let Object::Stream(s) = &*doc.get(obj) else { panic!("a stream") };
        let mut s = s.clone();
        let mut params = s.dict.get(b"PCAdded").and_then(Object::as_dict).cloned().unwrap();
        params.set(b"UserUnit".to_vec(), Object::Real(huge));
        s.dict.set(b"PCAdded".to_vec(), Object::Dict(params));
        doc.set(obj, Object::Stream(s));
        set_on_page(doc, 2, b"Rotate", Object::Int(90));
    });
    assert!(close(before, after), "drawn at {before:?}, then at {after:?}");
}

/// Adds a word to page 3 and turns the page. `old_item` drops the recorded `/DrawBasis` (as an
/// item written before it was recorded); `opaque_stream` rewrites the stream so it no longer starts
/// with its `q … cm` (so only the metadata tells the view). Returns where the item is listed.
fn listed_after_turn(old_item: bool, opaque_stream: bool) -> [f64; 4] {
    let mut doc = fixture();
    let text = AddedText { rect: [50.0, 700.0, 250.0, 750.0], text: "POSITION".into(), size: 24.0, ..AddedText::default() };
    add_content(&mut doc, 2, &Content::Text(text)).unwrap();
    set_on_page(&mut doc, 2, b"Rotate", Object::Int(90));
    let obj = list_added(&doc).into_iter().find(|a| a.page == 2).unwrap().obj;
    let Object::Stream(s) = &*doc.get(obj) else { panic!("a stream") };
    let mut dict = s.dict.clone();
    if old_item {
        let mut params = dict.get(b"PCAdded").and_then(Object::as_dict).cloned().unwrap();
        assert!(params.remove(b"DrawBasis").is_some(), "a new item records its view");
        dict.set(b"PCAdded".to_vec(), Object::Dict(params));
    }
    let mut data = if opaque_stream { b"0 g\n".to_vec() } else { Vec::new() };
    data.extend_from_slice(&s.decoded_within(1 << 20).unwrap());
    doc.set(obj, Object::Stream(pdfcraft_cos::Stream::flate(dict, &data)));
    list_added(&reopen(&doc)).into_iter().find(|a| a.page == 2).unwrap().content.rect()
}

/// Inside the 800 × 600 page the turned page shows.
fn on_turned_page(r: [f64; 4]) -> bool {
    r.iter().all(|v| (0.0..=800.0).contains(v)) && r[1] < 600.0 && r[3] <= 600.0
}

/// vangel76 on #7278: the view an item was drawn for is kept in its metadata, so listing items
/// doesn't inflate every item's stream to read it. With the stream's own matrix unreadable, the
/// item is still listed where the turned page shows it.
#[test]
fn the_view_an_item_was_drawn_for_is_read_from_its_metadata() {
    let shown = listed_after_turn(false, true);
    assert!(on_turned_page(shown), "{shown:?}");
}

/// An item written before the view was recorded falls back to the matrix its stream starts with.
#[test]
fn an_item_without_a_recorded_view_falls_back_to_its_stream() {
    let shown = listed_after_turn(true, false);
    assert!(on_turned_page(shown), "{shown:?}");
}

/// A saved `/DrawBasis` is used before looking at the stream, so listing marks and items does not
/// inflate any added-item stream. An item without a saved view still reads its stream's leading
/// `cm`.
#[test]
fn a_saved_basis_is_used_without_decoding_the_stream() {
    let mut doc = fixture();
    let text = AddedText { rect: [50.0, 700.0, 250.0, 750.0], text: "POSITION".into(), size: 24.0, ..AddedText::default() };
    add_content(&mut doc, 2, &Content::Text(text)).unwrap();
    set_on_page(&mut doc, 2, b"Rotate", Object::Int(90));
    let mut doc = reopen(&doc);
    let listed = |doc: &Document| list_added(doc).into_iter().find(|a| a.page == 2).unwrap().content.rect();
    let count = || crate::added::BASIS_STREAMS_DECODED.with(std::cell::Cell::get);
    crate::added::BASIS_STREAMS_DECODED.with(|n| n.set(0));
    let shown = listed(&doc);
    assert!(on_turned_page(shown), "the saved view places the item on the turned page: {shown:?}");
    assert_eq!(count(), 0, "a saved /DrawBasis must be used before any stream is decoded");

    let obj = list_added(&doc).into_iter().find(|a| a.page == 2).unwrap().obj;
    let Object::Stream(s) = &*doc.get(obj) else { panic!("a stream") };
    let mut dict = s.dict.clone();
    let mut params = dict.get(b"PCAdded").and_then(Object::as_dict).cloned().unwrap();
    assert!(params.remove(b"DrawBasis").is_some(), "a new item records its view");
    dict.set(b"PCAdded".to_vec(), Object::Dict(params));
    doc.set(obj, Object::Stream(pdfcraft_cos::Stream { dict, raw: s.raw.clone() }));
    let doc = reopen(&doc);
    crate::added::BASIS_STREAMS_DECODED.with(|n| n.set(0));
    let shown = listed(&doc);
    assert!(on_turned_page(shown), "the stream's leading cm places the item on the turned page: {shown:?}");
    assert_eq!(count(), 1, "without a saved view the stream's leading cm is read");
}

/// A stored `/UserUnit` that is an indirect reference must be read like a direct number: the
/// listed box and text size are not scaled twice, and a restyle keeps writing the same unit.
#[test]
fn an_indirect_recorded_user_unit_is_read_like_a_direct_one() {
    /// Returns the listed box and size before a restyle, the same after it, and the stored unit.
    fn listed_and_restyled(indirect: bool) -> ([f64; 4], f64, [f64; 4], f64, Option<f64>) {
        let mut doc = fixture();
        set_on_page(&mut doc, 2, b"UserUnit", Object::Real(2.0));
        let text = AddedText { rect: [50.0, 700.0, 250.0, 750.0], text: "POSITION".into(), size: 24.0, ..AddedText::default() };
        add_content(&mut doc, 2, &Content::Text(text)).unwrap();
        if indirect {
            let obj = list_added(&doc).into_iter().find(|a| a.page == 2).unwrap().obj;
            let Object::Stream(s) = &*doc.get(obj) else { panic!("a stream") };
            let mut s = s.clone();
            let mut params = s.dict.get(b"PCAdded").and_then(Object::as_dict).cloned().unwrap();
            let unit = Object::Ref(doc.add(Object::Real(2.0)));
            params.set(b"UserUnit".to_vec(), unit);
            s.dict.set(b"PCAdded".to_vec(), Object::Dict(params));
            doc.set(obj, Object::Stream(s));
        }
        let mut doc = reopen(&doc);
        let Content::Text(t) = list_added(&doc).into_iter().find(|a| a.page == 2).unwrap().content else { panic!("text") };
        let before = (t.rect, t.size);
        update_content(&mut doc, 2, 0, &Content::Text(AddedText { text: "RESTYLED".into(), ..t })).unwrap();
        let doc = reopen(&doc);
        let Content::Text(after) = list_added(&doc).into_iter().find(|a| a.page == 2).unwrap().content else { panic!("text") };
        let obj = list_added(&doc).into_iter().find(|a| a.page == 2).unwrap().obj;
        let Object::Stream(s) = &*doc.get(obj) else { panic!("a stream") };
        let params = s.dict.get(b"PCAdded").and_then(Object::as_dict).unwrap();
        let unit = params.get(b"UserUnit").map(|u| doc.resolve(u).as_f64().unwrap());
        (before.0, before.1, after.rect, after.size, unit)
    }
    let direct = listed_and_restyled(false);
    let indirect = listed_and_restyled(true);
    assert!(close(direct.0, indirect.0), "direct lists {:?}, indirect lists {:?}", direct.0, indirect.0);
    assert!((direct.1 - 24.0).abs() < 1e-9, "the direct unit lists the 24 pt size, not the doubled {}", direct.1);
    assert!((direct.1 - indirect.1).abs() < 1e-9, "direct size {}, indirect size {}", direct.1, indirect.1);
    assert!(close(direct.2, indirect.2), "direct restyles to {:?}, indirect to {:?}", direct.2, indirect.2);
    assert!((direct.3 - indirect.3).abs() < 1e-9, "direct restyled size {}, indirect {}", direct.3, indirect.3);
    assert_eq!(direct.4, Some(2.0), "the direct item keeps its unit");
    assert_eq!(indirect.4, Some(2.0), "the restyled indirect item keeps the same unit");
}
