//! Loaded fonts are whole while a document is edited and reduced in the saved file.
use pdfcraft_engine::{AddedContent, AddedText, BlockStyle, DocId, Edit, Session};
use pdfcraft_render::{PageRenderer, RenderRequest};
use std::sync::Arc;

/// Inter with a trailer no table refers to: a face as large as a Chinese one, different per `id`.
fn large_face(id: u8) -> Arc<Vec<u8>> {
    let mut bytes = include_bytes!("../../../../assets/fonts/Inter-Regular.ttf").to_vec();
    // Not compressible, as outlines aren't.
    let mut state = u32::from(id) + 1;
    bytes.resize_with(2 << 20, || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state as u8
    });
    Arc::new(bytes)
}

fn blank(s: &mut Session, pages: usize) -> DocId {
    let doc = pdfcraft_create::blank(300.0, 200.0, pages).unwrap();
    let bytes = pdfcraft_cos::write_full(&doc, &pdfcraft_cos::SaveOptions::default()).unwrap();
    s.open("fonts.pdf", None, Arc::new(bytes), None).unwrap()
}

fn load(s: &mut Session, id: DocId, page: usize, bytes: Arc<Vec<u8>>) -> String {
    let known: Vec<_> = s.get(id).unwrap().text_editor_fonts(page).into_iter().map(|f| f.resource).collect();
    s.apply(id, Edit::RegisterTextFont { page, bytes }).unwrap();
    s.get(id).unwrap().text_editor_fonts(page).into_iter().map(|f| f.resource).find(|r| !known.contains(r)).unwrap()
}

/// A session with a saved document that uses the font: it keeps the font at hand whatever other
/// tests load, as the document a font was loaded into does.
fn holding(bytes: Arc<Vec<u8>>) -> Session {
    let mut s = Session::new();
    let id = blank(&mut s, 1);
    load(&mut s, id, 0, bytes);
    let saved = s.save_bytes(id).unwrap();
    s.mark_saved(id, saved, None).unwrap();
    s
}

fn text(resource: &str, text: &str, y: f64) -> AddedText {
    AddedText { rect: [20.0, y, 280.0, y + 20.0], text: text.into(), size: 14.0, font_resource: Some(resource.into()), ..AddedText::default() }
}

fn pixels(bytes: Arc<Vec<u8>>, page: usize) -> Vec<u8> {
    let mut r = PageRenderer::new(bytes, Default::default());
    let out = r.render(RenderRequest { page, scale: 2.0, ..Default::default() });
    assert!(out.error.is_none(), "{:?}", out.error);
    out.rgba.to_vec()
}

fn reopen(s: &mut Session, bytes: Arc<Vec<u8>>) -> DocId {
    s.open("saved.pdf", None, bytes, None).unwrap()
}

#[test]
fn a_saved_file_holds_only_the_characters_in_use_and_can_still_be_edited() {
    let _held = holding(large_face(1));
    let mut s = Session::new();
    let id = blank(&mut s, 1);
    let used = load(&mut s, id, 0, large_face(1));
    load(&mut s, id, 0, large_face(2));
    s.apply(id, Edit::AddText { page: 0, text: text(&used, "Loss 7361 é", 100.0) }).unwrap();
    let shown = pixels(s.get(id).unwrap().display.clone(), 0);

    for full in [false, true] {
        let saved = if full { s.save_full_bytes(id) } else { s.save_bytes(id) }.unwrap();
        assert!(saved.len() < 200_000, "{} bytes", saved.len());
        assert_eq!(pixels(saved.clone(), 0), shown);
        let re = reopen(&mut s, saved);
        let doc = s.get(re).unwrap();
        assert_eq!(doc.text_editor_fonts(0).iter().filter(|f| f.resource.starts_with("PCFull")).count(), 1, "the unused font is gone");
        assert!(doc.text_lines(0).iter().any(|l| l.text.contains("7361 é")));

        // Characters the file no longer has: "Qwx" were not in the text.
        let AddedContent::Text(mut t) = doc.added()[0].content.clone() else { panic!("text stays editable") };
        t.text = "Loss 7361 é Qwx".into();
        s.apply(re, Edit::UpdateContent { page: 0, index: 0, content: AddedContent::Text(t) }).unwrap();
        s.apply(id, Edit::UpdateContent { page: 0, index: 0, content: AddedContent::Text(text(&used, "Loss 7361 é Qwx", 100.0)) }).unwrap();
        assert_eq!(pixels(s.get(re).unwrap().display.clone(), 0), pixels(s.get(id).unwrap().display.clone(), 0));
        s.undo(id).unwrap();

        let again = s.save_bytes(re).unwrap();
        assert!(again.len() < 400_000, "{} bytes", again.len());
        assert_eq!(pixels(again, 0), pixels(s.get(re).unwrap().display.clone(), 0));
    }
}

#[test]
fn editing_goes_on_after_a_save_with_the_same_font() {
    let mut s = Session::new();
    let id = blank(&mut s, 2);
    let first = load(&mut s, id, 0, large_face(3));
    let second = load(&mut s, id, 1, large_face(3));
    s.apply(id, Edit::AddText { page: 0, text: text(&first, "one", 100.0) }).unwrap();
    s.apply(id, Edit::AddText { page: 1, text: text(&second, "two", 100.0) }).unwrap();
    for (round, word) in ["Zebra", "Quick", "Jumps"].into_iter().enumerate() {
        let saved = s.save_bytes(id).unwrap();
        s.mark_saved(id, saved, None).unwrap();
        let y = 20.0 + 25.0 * round as f64;
        s.apply(id, Edit::AddText { page: 0, text: text(&first, word, y) }).unwrap();
        let shown = [0, 1].map(|p| pixels(s.get(id).unwrap().display.clone(), p));
        let saved = s.save_bytes(id).unwrap();
        assert!(saved.len() < 800_000, "{} bytes", saved.len());
        assert_eq!([0, 1].map(|p| pixels(saved.clone(), p)), shown);
    }
    let lines = |s: &Session, p| s.get(id).unwrap().text_lines(p).iter().map(|l| l.text.clone()).collect::<Vec<_>>().join(" ");
    for word in ["one", "Zebra", "Quick", "Jumps"] {
        assert!(lines(&s, 0).contains(word), "{word}: {}", lines(&s, 0));
    }
    assert!(lines(&s, 1).contains("two"));
}

#[test]
fn a_paragraph_reduced_on_saving_takes_new_characters() {
    let _held = holding(large_face(4));
    let mut s = Session::new();
    let id = blank(&mut s, 1);
    let font = load(&mut s, id, 0, large_face(4));
    s.apply(id, Edit::AddText { page: 0, text: text(&font, "plain", 100.0) }).unwrap();
    let saved = s.save_bytes(id).unwrap();
    let re = reopen(&mut s, saved);
    let style = BlockStyle::default();
    let layout = s.get(re).unwrap().text_edit_layout(0, 0, "Quartz 90", &style).unwrap();
    assert!(layout.draft_rect.is_some());
    s.apply(re, Edit::EditTextBlock { page: 0, block: 0, text: "Quartz 90".into(), style }).unwrap();
    let doc = s.get(re).unwrap();
    assert_eq!(doc.text_blocks(0)[0].editor_text, "Quartz 90");
    assert!(doc.text_lines(0).iter().all(|l| l.base_font.contains("Inter")), "in its own face");
}

#[test]
fn a_file_saved_with_whole_fonts_shrinks_when_saved_again() {
    let mut s = Session::new();
    let id = blank(&mut s, 1);
    let used = load(&mut s, id, 0, large_face(5));
    load(&mut s, id, 0, large_face(6));
    s.apply(id, Edit::AddText { page: 0, text: text(&used, "old file", 100.0) }).unwrap();
    // The working bytes: what earlier versions saved.
    let whole = s.recovery_snapshot(id).unwrap().bytes;
    assert!(whole.len() > 3 << 20, "{} bytes", whole.len());
    let old = reopen(&mut s, whole.clone());
    assert_eq!(s.save_bytes(old).unwrap(), whole, "an unedited file is not rewritten");
    s.apply(old, Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
    let saved = s.save_bytes(old).unwrap();
    assert!(saved.len() < 200_000, "{} bytes", saved.len());
    assert_eq!(pixels(saved, 0), pixels(s.get(old).unwrap().display.clone(), 0));
}

#[test]
fn a_loaded_font_no_text_uses_yet_stays_a_choice_after_saving() {
    for full in [false, true] {
        let mut s = Session::new();
        let id = blank(&mut s, 2);
        let font = load(&mut s, id, 1, large_face(7));
        let offered = |s: &Session, page| s.get(id).unwrap().text_editor_fonts(page).iter().any(|f| f.resource == font);
        for _ in 0..2 {
            s.apply(id, Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
            let saved = if full { s.save_full_bytes(id) } else { s.save_bytes(id) }.unwrap();
            assert!(saved.len() < 200_000, "{} bytes", saved.len());
            s.mark_saved(id, saved.clone(), None).unwrap();
            assert!(offered(&s, 1) && !offered(&s, 0));
            assert!(!s.get(id).unwrap().dirty);
            assert_eq!(s.save_bytes(id).unwrap(), saved, "keeping the font is no change to save");
        }
        s.apply(id, Edit::AddText { page: 1, text: text(&font, "later", 100.0) }).unwrap();
        let style = BlockStyle { resource: Some(font.clone()), ..BlockStyle::default() };
        assert!(s.get(id).unwrap().text_edit_layout(1, 0, "later on", &style).is_ok());
        let saved = s.save_bytes(id).unwrap();
        assert!(saved.len() < 300_000, "{} bytes", saved.len());
        assert_eq!(pixels(saved, 1), pixels(s.get(id).unwrap().display.clone(), 1));
    }
}

#[test]
fn every_loaded_font_stays_usable_after_saving_and_choices_stay_bounded() {
    // More fonts than are remembered without a document, and more bytes than a page's choices.
    const FONTS: u8 = 17;
    let mut s = Session::new();
    let id = blank(&mut s, 1);
    let mut names = Vec::new();
    for i in 0..FONTS {
        s.apply(id, Edit::RegisterTextFont { page: 0, bytes: large_face(20 + i) }).unwrap();
        names.push(format!("PCFull{i}"));
        s.apply(id, Edit::AddText { page: 0, text: text(&names[usize::from(i)], "ab", 10.0 * f64::from(i)) }).unwrap();
    }
    let saved = s.save_bytes(id).unwrap();
    s.mark_saved(id, saved, None).unwrap();
    let fonts = s.get(id).unwrap().text_editor_fonts(0);
    assert!(names.iter().all(|n| fonts.iter().any(|f| f.resource == *n)));
    assert!(fonts.iter().map(|f| f.bytes.len()).sum::<usize>() <= 32 << 20);
    for name in &names {
        s.apply(id, Edit::AddText { page: 0, text: text(name, "Qz", 180.0) }).unwrap();
        s.undo(id).unwrap();
    }
}

#[test]
fn shaped_and_pasted_text_can_be_edited_after_reopening() {
    let _held = holding(large_face(8));
    let mut s = Session::new();
    let id = blank(&mut s, 2);
    let first = load(&mut s, id, 0, large_face(8));
    let second = load(&mut s, id, 1, large_face(8));
    assert_eq!(first, second);
    // A combining mark is shaped: the item draws with a font of its own beside the one it names.
    s.apply(id, Edit::AddText { page: 0, text: text(&first, "e\u{301}", 100.0) }).unwrap();
    s.apply(id, Edit::AddText { page: 1, text: text(&second, "cd", 100.0) }).unwrap();
    let saved = s.save_bytes(id).unwrap();
    assert!(saved.len() < 400_000, "{} bytes", saved.len());
    let re = reopen(&mut s, saved);
    s.apply(re, Edit::UpdateContent { page: 0, index: 0, content: AddedContent::Text(text(&first, "o\u{301} new", 100.0)) }).unwrap();
    let re_paste = AddedContent::Text(text(&first, "ab", 60.0));
    s.apply(re, Edit::PasteContent { page: 1, content: re_paste, file: None }).unwrap();
    assert!(s.get(re).unwrap().text_lines(1).iter().any(|l| l.text.contains("ab")));
}
