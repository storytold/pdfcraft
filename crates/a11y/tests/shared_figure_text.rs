use pdfcraft_a11y::{Options, Rule, Status, check};
use pdfcraft_cos::{Dict, Document, Object, PdfString};

#[test]
fn shared_and_direct_figure_text_have_the_same_presence_rules() {
    let mut doc = Document::new_empty();
    let root = doc.add(Dict::new());
    let catalog = doc.root().unwrap();
    doc.update_dict(catalog, |d| d.set(b"StructTreeRoot".to_vec(), Object::Ref(root))).unwrap();
    let text = |s: &str| Object::String(PdfString::text(s));
    let label = doc.add(text("Map"));
    let blank = doc.add(text(" "));
    let mut figures = Vec::new();
    for (key, value) in [
        (b"Alt".as_slice(), Object::Ref(label)),
        (b"ActualText", Object::Ref(label)),
        (b"Alt", Object::Ref(blank)),
        (b"ActualText", Object::Ref(blank)),
        (b"Alt", text("Map")),
        (b"Alt", text(" ")),
    ] {
        let mut figure = Dict::new();
        figure.set(b"Type".to_vec(), Object::name("StructElem"));
        figure.set(b"S".to_vec(), Object::name("Figure"));
        figure.set(b"P".to_vec(), Object::Ref(root));
        figure.set(key.to_vec(), value);
        figures.push(doc.add(figure));
    }
    doc.update_dict(root, |d| {
        d.set(b"Type".to_vec(), Object::name("StructTreeRoot"));
        d.set(b"K".to_vec(), Object::Array(figures.iter().copied().map(Object::Ref).collect()));
    })
    .unwrap();

    let rule = Rule::FiguresAltText;
    let report = check(&doc, &Options { rules: [rule].into(), pages: None });
    let result = report.result(rule).unwrap();
    assert_eq!(result.status, Status::Failed);
    let missing: Vec<_> = result.findings.iter().map(|f| f.object).collect();
    assert_eq!(missing, [Some(figures[2]), Some(figures[3]), Some(figures[5])]);
}
