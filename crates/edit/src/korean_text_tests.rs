use super::{page_content_bytes, reopen, text_page};
use crate::added::{AddedText, Content, add_content, first_undrawable, list_added, text_rect, update_content};
use crate::text;

/// Hangul syllables, a compatibility jamo typed on its own, Latin and digits on one line (#7675).
const KOREAN: &str = "Agpq 안녕하세요 한국어 ㅋ 123";

fn page_text(doc: &crate::Document) -> String {
    text::text_lines(doc, 0).unwrap().iter().map(|line| line.text.as_str()).collect()
}

/// Add Text with Korean: drawn with the Korean face, kept as typed after a save and reopen, and
/// retyped in place. Without a Korean face the item is refused, naming the build input, and the
/// page is left as it was.
#[test]
fn added_korean_text_is_drawn_and_retyped_after_reopen() {
    let mut doc = text_page("BT /F1 12 Tf 72 650 Td (Untouched neighbour) Tj ET");
    let mut item = AddedText { text: KOREAN.into(), rect: [72.0, 480.0, 560.0, 520.0], size: 16.0, ..Default::default() };
    item.rect = text_rect(&item);
    if pdfcraft_fonts::document_korean_font().is_none() {
        let before = page_content_bytes(&doc, 0);
        assert!(add_content(&mut doc, 0, &Content::Text(item)).unwrap_err().to_string().contains("CRAFT_FONTS_DIR"));
        assert_eq!(page_content_bytes(&doc, 0), before);
        return;
    }
    assert_eq!(first_undrawable(&item), None, "every character of {KOREAN:?} has a face");
    let index = add_content(&mut doc, 0, &Content::Text(item.clone())).unwrap();
    let mut doc = reopen(&doc);
    assert_eq!(list_added(&doc)[0].content, Content::Text(item.clone()));
    assert_eq!(page_text(&doc), format!("Untouched neighbour{KOREAN}"));
    let content = String::from_utf8_lossy(&page_content_bytes(&doc, 0)).into_owned();
    assert!(!content.contains("(?"), "no character is written as ?: {content}");

    let mut changed = AddedText { text: "Agpq 수정됨 123".into(), ..item };
    changed.rect = text_rect(&changed);
    update_content(&mut doc, 0, index, &Content::Text(changed.clone())).unwrap();
    let doc = reopen(&doc);
    assert_eq!(list_added(&doc)[0].content, Content::Text(changed.clone()));
    assert_eq!(page_text(&doc), format!("Untouched neighbour{}", changed.text));
}

/// Add Text with Korean and a Hanja the Korean face lacks: the Hanja comes from the next face
/// that has it, as in Edit Text, instead of refusing the item for want of one face that has both.
#[test]
fn added_korean_text_takes_a_hanja_its_face_lacks_from_another_face() {
    let Some(korean) = pdfcraft_fonts::document_korean_font() else {
        eprintln!("built without a craft-fonts Korean face: the fallback is checked with CRAFT_FONTS_DIR");
        return;
    };
    // 働 is a Japanese-made character, outside the Korean character sets the Korean face covers.
    if pdfcraft_fonts::japanese_glyph_from(korean, '働').is_ok() || pdfcraft_fonts::document_japanese_font().is_none() {
        eprintln!("the Korean face has 働, or there is no Japanese face: the fallback isn't exercised");
        return;
    }
    let mut doc = text_page("BT /F1 12 Tf 72 650 Td (Untouched neighbour) Tj ET");
    let mut item = AddedText { text: "한글 働".into(), rect: [72.0, 480.0, 560.0, 520.0], size: 16.0, ..Default::default() };
    item.rect = text_rect(&item);
    assert_eq!(first_undrawable(&item), None);
    add_content(&mut doc, 0, &Content::Text(item.clone())).unwrap();
    let doc = reopen(&doc);
    assert_eq!(page_text(&doc), format!("Untouched neighbour{}", item.text));
}

/// Korean and Greek on one line: each takes the face that has it, the Korean face and the bundled
/// Inter face, and neither is written as `?`.
#[test]
fn added_korean_and_greek_text_take_a_face_each() {
    if pdfcraft_fonts::document_korean_font().is_none() || pdfcraft_fonts::document_latin_fonts(false).is_empty() {
        eprintln!("built without a Korean or a bundled Latin face: the mix is checked with CRAFT_FONTS_DIR");
        return;
    }
    let mut doc = text_page("BT /F1 12 Tf 72 650 Td (Untouched neighbour) Tj ET");
    let mut item =
        AddedText { text: "한글 Καλημέρα 안녕 ab".into(), rect: [72.0, 480.0, 560.0, 520.0], size: 16.0, ..Default::default() };
    item.rect = text_rect(&item);
    assert_eq!(first_undrawable(&item), None);
    add_content(&mut doc, 0, &Content::Text(item.clone())).unwrap();
    let doc = reopen(&doc);
    assert_eq!(list_added(&doc)[0].content, Content::Text(item.clone()));
    assert_eq!(page_text(&doc), format!("Untouched neighbour{}", item.text));
    let page = pdfcraft_model::pages(&doc).swap_remove(0);
    let res = doc.resolve(page.dict.get(b"Resources").unwrap());
    let fonts = doc.resolve(res.as_dict().unwrap().get(b"Font").unwrap());
    let names: Vec<_> = fonts.as_dict().unwrap().iter().map(|(name, _)| String::from_utf8_lossy(name).into_owned()).collect();
    assert!(names.iter().any(|n| n.starts_with("PCCjk")) && names.iter().any(|n| n.starts_with("PCFull")), "{names:?}");
}
