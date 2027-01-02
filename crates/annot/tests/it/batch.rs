use crate::support::fixture::{annot_entries, blank, dict_of, str_of};
use pdfcraft_annot::{Meta, NewAnnotation, Shape, Style, add_annotations, page_refs};

#[test]
fn a_batch_keeps_each_comments_page_name_and_text() {
    let mut doc = blank(2);
    let pages = page_refs(&doc).unwrap();
    let news = [(1, "first"), (0, "second"), (1, "third")].map(|(page, text)| NewAnnotation {
        page,
        shape: Shape::Rectangle { rect: [10.0, 10.0, 50.0, 50.0] },
        style: Style::default(),
        contents: text.into(),
        author: "Ada".into(),
    });
    let metas = ["A", "B", "C"].map(|id| Meta { id: id.into(), date: None });
    let indices = add_annotations(&mut doc, &news, &metas).unwrap();
    assert_eq!(indices, [0, 0, 1]);
    for ((new, meta), index) in news.iter().zip(&metas).zip(indices) {
        let entry = &annot_entries(&doc, new.page)[index];
        let d = dict_of(&doc, entry).unwrap();
        assert_eq!(d.reference(b"P"), Some(pages[new.page]));
        assert_eq!(str_of(&doc, &d, b"NM").as_deref(), Some(meta.id.as_str()));
        assert_eq!(str_of(&doc, &d, b"Contents").as_deref(), Some(new.contents.as_str()));
    }
}
