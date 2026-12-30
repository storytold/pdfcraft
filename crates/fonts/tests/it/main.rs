use std::sync::Arc;

use pdfcraft_cos::{Dict, Document, ObjRef, Object, SaveOptions, write_full};
use pdfcraft_fonts::embedding::embed;

fn page_tree(doc: &Document) -> ObjRef {
    doc.get(doc.root().unwrap()).as_dict().unwrap().reference(b"Pages").unwrap()
}

#[test]
fn embedding_after_save_reuses_the_page_font() {
    let bytes = include_bytes!("../../../../assets/fonts/Inter-Regular.ttf");
    let mut doc = Document::new_empty();
    let mut fonts = Dict::new();
    let name = embed(&mut doc, &mut fonts, bytes, "Inter").unwrap();
    let tree = page_tree(&doc);
    let resources = Dict::from_iter([(b"Font".to_vec(), Object::Dict(fonts))]);
    let page = doc.add(Dict::from_iter([
        (b"Type".to_vec(), Object::name("Page")),
        (b"Parent".to_vec(), Object::Ref(tree)),
        (b"MediaBox".to_vec(), Object::Array(vec![0.into(), 0.into(), 612.into(), 792.into()])),
        (b"Resources".to_vec(), Object::Dict(resources)),
    ]));
    doc.update_dict(tree, |d| {
        d.set(b"Kids".to_vec(), Object::Array(vec![Object::Ref(page)]));
        d.set(b"Count".to_vec(), Object::Int(1));
    })
    .unwrap();

    let saved = write_full(&doc, &SaveOptions::default()).unwrap();
    let mut doc = Document::open(Arc::new(saved)).unwrap();
    let pages = doc.get(page_tree(&doc));
    let kids = pages.as_dict().unwrap().get(b"Kids").unwrap().as_array().unwrap();
    let page = doc.dict(kids.first().unwrap()).unwrap();
    let resources = doc.dict(page.get(b"Resources").unwrap()).unwrap();
    let mut fonts = doc.dict(resources.get(b"Font").unwrap()).unwrap();
    let before = doc.object_numbers().len();
    assert_eq!(embed(&mut doc, &mut fonts, bytes, "Inter").unwrap(), name);
    assert_eq!(doc.object_numbers().len(), before);
}
