//! Original synthetic COS objects and XFA templates for ordinary-widget relayout regressions.
use super::*;
use pdfcraft_cos::{ObjRef, PdfString, Stream};

fn pages(doc: &Document) -> Vec<ObjRef> {
    let catalog = doc.get(doc.root().unwrap());
    let tree = doc.resolve(catalog.as_dict().unwrap().get(b"Pages").unwrap());
    doc.resolve(tree.as_dict().unwrap().get(b"Kids").unwrap()).as_array().unwrap().iter().filter_map(Object::as_ref).collect()
}

fn annots(doc: &Document, page: ObjRef) -> Vec<ObjRef> {
    doc.get(page)
        .as_dict()
        .unwrap()
        .get(b"Annots")
        .map(|a| doc.resolve(a).as_array().unwrap().iter().filter_map(Object::as_ref).collect())
        .unwrap_or_default()
}

fn add_field(doc: &mut Document, field: ObjRef) {
    let root = doc.root().unwrap();
    let catalog = doc.get(root).as_dict().unwrap().clone();
    let original = catalog.get(b"AcroForm").unwrap();
    let mut acro = doc.resolve(original).as_dict().unwrap().clone();
    let mut fields = doc.resolve(acro.get(b"Fields").unwrap()).as_array().unwrap().clone();
    fields.push(Object::Ref(field));
    acro.set(b"Fields".to_vec(), Object::Array(fields));
    if let Some(r) = original.as_ref() {
        doc.set(r, Object::Dict(acro));
    } else {
        doc.update_dict(root, |d| d.set(b"AcroForm".to_vec(), Object::Dict(acro))).unwrap();
    }
}

fn widget(doc: &mut Document, page: ObjRef, parent: Option<ObjRef>, name: Option<&str>) -> ObjRef {
    let mut d = Dict::new();
    d.set(b"Type".to_vec(), Object::name("Annot"));
    d.set(b"Subtype".to_vec(), Object::name("Widget"));
    d.set(b"Rect".to_vec(), Object::Array([72, 400, 272, 424].into_iter().map(Object::Int).collect()));
    d.set(b"P".to_vec(), Object::Ref(page));
    if let Some(parent) = parent {
        d.set(b"Parent".to_vec(), Object::Ref(parent));
    }
    if let Some(name) = name {
        d.set(b"FT".to_vec(), Object::name("Tx"));
        d.set(b"T".to_vec(), Object::String(PdfString::text(name)));
        d.set(b"V".to_vec(), Object::String(PdfString::text("ordinary value")));
    }
    let appearance = doc.add(Object::Stream(Stream::from_raw(Dict::new(), b"0 0 1 rg 0 0 20 20 re f".to_vec())));
    let mut ap = Dict::new();
    ap.set(b"N".to_vec(), Object::Ref(appearance));
    d.set(b"AP".to_vec(), Object::Dict(ap));
    doc.add(Object::Dict(d))
}

fn attach(doc: &mut Document, page: ObjRef, refs: &[ObjRef]) {
    let mut list: Vec<Object> = annots(doc, page).into_iter().map(Object::Ref).collect();
    list.extend(refs.iter().copied().map(Object::Ref));
    // Exercise an indirect annotation array, as real PDFs may use one.
    let array = doc.add(Object::Array(list));
    doc.update_dict(page, |d| d.set(b"Annots".to_vec(), Object::Ref(array))).unwrap();
}

fn ordinary_widget_stays(doc: &Document, field: ObjRef, widget: ObjRef, page_index: usize, original: &Dict) {
    let page = pages(doc)[page_index];
    assert_eq!(annots(doc, page).iter().filter(|&&r| r == widget).count(), 1, "the ordinary widget is listed exactly once on its new page");
    let mut expected = original.clone();
    expected.set(b"P".to_vec(), Object::Ref(page));
    let catalog = doc.get(doc.root().unwrap());
    let tree = doc.resolve(catalog.as_dict().unwrap().get(b"StructTreeRoot").unwrap());
    let parents = doc.resolve(tree.as_dict().unwrap().get(b"ParentTree").unwrap());
    let nums = parents.as_dict().unwrap().get(b"Nums").unwrap().as_array().unwrap();
    let (pairs, remainder) = nums.as_chunks::<2>();
    assert!(remainder.is_empty());
    let (key, form) = pairs
        .iter()
        .find_map(|[key, value]| {
            let element = doc.resolve(value);
            let form = element.as_dict()?;
            let objr = form.get(b"K")?.as_dict()?;
            (objr.get(b"Obj")?.as_ref() == Some(widget)).then(|| (key.clone(), form.clone()))
        })
        .expect("the carried widget has a parent tree entry");
    assert_eq!(form.name(b"S"), Some(b"Form".as_slice()));
    assert_eq!(form.get(b"Pg"), Some(&Object::Ref(page)));
    assert_eq!(form.get(b"K").unwrap().as_dict().unwrap().get(b"Pg"), Some(&Object::Ref(page)));
    expected.set(b"StructParent".to_vec(), key);
    assert_eq!(doc.get(widget).as_dict(), Some(&expected), "only the page and its structure association change");
    let acro = doc.resolve(catalog.as_dict().unwrap().get(b"AcroForm").unwrap());
    let fields = doc.resolve(acro.as_dict().unwrap().get(b"Fields").unwrap());
    assert!(fields.as_array().unwrap().iter().any(|f| f.as_ref() == Some(field)), "the original field remains registered");
}

fn dynamic_form() -> (Document, Template) {
    let xdp = one_area_form("layout=\"tb\"", r#"<field name="notes" w="4in" minH="0.3in"><ui><textEdit multiLine="1"/></ui></field>"#);
    let mut doc = Document::open(Arc::new(shell(&xdp))).unwrap();
    render_into(&mut doc).unwrap();
    let tpl = crate::script::template_of(&doc).unwrap();
    (doc, tpl)
}

#[test]
fn ordinary_merged_widget_survives_repeated_relayout_and_save() {
    let (mut doc, tpl) = dynamic_form();
    let old_page = pages(&doc)[0];
    let generated = annots(&doc, old_page);
    let extra = widget(&mut doc, old_page, None, Some("extra"));
    add_field(&mut doc, extra);
    attach(&mut doc, old_page, &[extra]);
    let original = doc.get(extra).as_dict().unwrap().clone();
    for _ in 0..2 {
        rerender(&mut doc, &tpl).unwrap();
        assert_ne!(pages(&doc)[0], old_page);
        ordinary_widget_stays(&doc, extra, extra, 0, &original);
        let current = annots(&doc, pages(&doc)[0]);
        assert!(generated.iter().all(|r| !current.contains(r)), "layout widgets are regenerated, not carried");
        assert_eq!(current.len(), generated.len() + 1, "repeated relayout does not duplicate either kind");
        doc = Document::open(Arc::new(write_incremental(&doc, &SaveOptions::default()).unwrap())).unwrap();
        ordinary_widget_stays(&doc, extra, extra, 0, &original);
    }
}

#[test]
fn nested_ordinary_widgets_keep_their_field_but_generated_children_stay_out() {
    let (mut doc, tpl) = dynamic_form();
    let page = pages(&doc)[0];
    let parent = doc.add(Object::Dict(Dict::new()));
    let field = doc.add(Object::Dict(Dict::new()));
    let first = widget(&mut doc, page, Some(field), None);
    let second = widget(&mut doc, page, Some(field), None);
    // Missing /P is legal: page membership still comes from /Annots.
    doc.update_dict(second, |d| {
        d.remove(b"P");
    })
    .unwrap();
    let generated_parent = doc.add(Object::Dict(Dict::new()));
    let generated_child = widget(&mut doc, page, Some(generated_parent), None);
    doc.update_dict(generated_parent, |d| {
        d.set(crate::pdf::SOM_KEY.to_vec(), Object::String(PdfString::text("form[0].old[0]")));
        d.set(b"Parent".to_vec(), Object::Ref(parent));
        d.set(b"Kids".to_vec(), Object::Array(vec![Object::Ref(generated_child)]));
    })
    .unwrap();
    doc.update_dict(field, |d| {
        d.set(b"FT".to_vec(), Object::name("Tx"));
        d.set(b"T".to_vec(), Object::String(PdfString::text("extra")));
        d.set(b"V".to_vec(), Object::String(PdfString::text("nested value")));
        d.set(b"Parent".to_vec(), Object::Ref(parent));
        d.set(b"Kids".to_vec(), Object::Array(vec![Object::Ref(first), Object::Ref(second)]));
    })
    .unwrap();
    doc.update_dict(parent, |d| {
        d.set(b"T".to_vec(), Object::String(PdfString::text("ordinary")));
        d.set(b"Kids".to_vec(), Object::Array(vec![Object::Ref(field), Object::Ref(generated_parent)]));
    })
    .unwrap();
    add_field(&mut doc, parent);
    attach(&mut doc, page, &[first, second, generated_child, first]);
    let first_before = doc.get(first).as_dict().unwrap().clone();
    let second_before = doc.get(second).as_dict().unwrap().clone();
    let field_before = doc.get(field).as_dict().unwrap().clone();
    let parent_before = doc.get(parent).as_dict().unwrap().clone();
    rerender(&mut doc, &tpl).unwrap();
    ordinary_widget_stays(&doc, parent, first, 0, &first_before);
    ordinary_widget_stays(&doc, parent, second, 0, &second_before);
    assert_eq!(doc.get(field).as_dict(), Some(&field_before));
    assert_eq!(doc.get(parent).as_dict(), Some(&parent_before));
    assert!(!annots(&doc, pages(&doc)[0]).contains(&generated_child), "a generated ancestor owns its widgets even without a marker on the widget");
}

#[test]
fn ordinary_signature_widget_keeps_value_and_appearance_references() {
    let (mut doc, tpl) = dynamic_form();
    let page = pages(&doc)[0];
    let extra = widget(&mut doc, page, None, Some("approval"));
    // Synthetic dictionary only: this checks object preservation, not cryptographic validity.
    let signature = doc.add(Object::Dict(Dict::new()));
    doc.update_dict(extra, |d| {
        d.set(b"FT".to_vec(), Object::name("Sig"));
        d.set(b"V".to_vec(), Object::Ref(signature));
    })
    .unwrap();
    add_field(&mut doc, extra);
    attach(&mut doc, page, &[extra]);
    let original = doc.get(extra).as_dict().unwrap().clone();
    rerender(&mut doc, &tpl).unwrap();
    ordinary_widget_stays(&doc, extra, extra, 0, &original);
    assert!(doc.get(signature).as_dict().is_some());
}

#[test]
fn ordinary_widget_on_a_removed_page_moves_to_the_last_remaining_page() {
    let body: String = (0..5).map(|i| format!(r#"<field name="row{i}" w="4in" h="4in"><ui><textEdit/></ui></field>"#)).collect();
    let xdp = one_area_form("layout=\"tb\"", &body);
    let mut doc = Document::open(Arc::new(shell(&xdp))).unwrap();
    render_into(&mut doc).unwrap();
    let old_pages = pages(&doc);
    assert!(old_pages.len() > 1);
    let old_last = *old_pages.last().unwrap();
    let extra = widget(&mut doc, old_last, None, Some("last-page-extra"));
    add_field(&mut doc, extra);
    attach(&mut doc, old_last, &[extra]);
    let original = doc.get(extra).as_dict().unwrap().clone();
    let mut tpl = crate::script::template_of(&doc).unwrap();
    // Model removing repeated form rows through the same relayout entry point.
    tpl.root.children.truncate(1);
    let report = rerender(&mut doc, &tpl).unwrap();
    assert!(report.pages < old_pages.len());
    ordinary_widget_stays(&doc, extra, extra, pages(&doc).len() - 1, &original);
    assert!(
        report.warnings.iter().any(|w| w.contains("widget") && w.contains("last page")),
        "page shrink must disclose the changed widget placement"
    );
}

#[test]
fn cyclic_field_and_page_trees_keep_one_ordinary_widget() {
    let (mut doc, tpl) = dynamic_form();
    let page = pages(&doc)[0];
    let parent = doc.add(Object::Dict(Dict::new()));
    let extra = widget(&mut doc, page, Some(parent), None);
    doc.update_dict(parent, |d| {
        d.set(b"T".to_vec(), Object::String(PdfString::text("cyclic")));
        d.set(b"FT".to_vec(), Object::name("Tx"));
        d.set(b"Kids".to_vec(), Object::Array(vec![Object::Ref(extra), Object::Ref(parent)]));
    })
    .unwrap();
    add_field(&mut doc, parent);
    attach(&mut doc, page, &[extra, extra]);
    let original = doc.get(extra).as_dict().unwrap().clone();
    let catalog = doc.get(doc.root().unwrap());
    let tree = catalog.as_dict().unwrap().get(b"Pages").and_then(Object::as_ref).unwrap();
    doc.update_dict(tree, |d| d.set(b"Kids".to_vec(), Object::Array(vec![Object::Ref(page), Object::Ref(tree)]))).unwrap();
    rerender(&mut doc, &tpl).unwrap();
    ordinary_widget_stays(&doc, parent, extra, 0, &original);
}

#[test]
fn generated_ownership_wins_when_a_widget_is_shared_with_ordinary_fields() {
    for key in [crate::pdf::SOM_KEY, crate::pdf::NODE_KEY] {
        let (mut doc, tpl) = dynamic_form();
        let page = pages(&doc)[0];
        let shared = widget(&mut doc, page, None, Some("shared"));
        add_field(&mut doc, shared);
        let mut parent = Dict::new();
        parent.set(key.to_vec(), Object::String(PdfString::text("form[0].old[0]")));
        parent.set(b"Kids".to_vec(), Object::Array(vec![Object::Ref(shared)]));
        let parent = doc.add(Object::Dict(parent));
        add_field(&mut doc, parent);
        attach(&mut doc, page, &[shared]);
        rerender(&mut doc, &tpl).unwrap();
        assert!(!annots(&doc, pages(&doc)[0]).contains(&shared), "a generated-owned widget is not carried from an older layout");
    }
}

fn deep_page_subtree(hidden_page: bool) -> (Document, Template, ObjRef, Dict, ObjRef, Dict) {
    let body: String = (0..6).map(|i| format!(r#"<field name="row{i}" w="4in" h="4in"><ui><textEdit/></ui></field>"#)).collect();
    let xdp = one_area_form("layout=\"tb\"", &body);
    let mut doc = Document::open(Arc::new(shell(&xdp))).unwrap();
    render_into(&mut doc).unwrap();
    let old = pages(&doc);
    assert_eq!(old.len(), 3, "the fixture has a first, middle and last page");
    let prefix = widget(&mut doc, old[0], None, Some("before-depth-cut"));
    let tail = widget(&mut doc, old[2], None, Some("after-depth-cut"));
    add_field(&mut doc, prefix);
    add_field(&mut doc, tail);
    attach(&mut doc, old[0], &[prefix]);
    attach(&mut doc, old[2], &[tail]);
    let prefix_before = doc.get(prefix).as_dict().unwrap().clone();
    let tail_before = doc.get(tail).as_dict().unwrap().clone();
    let catalog = doc.get(doc.root().unwrap());
    let root = catalog.as_dict().unwrap().get(b"Pages").and_then(Object::as_ref).unwrap();
    let mut child = hidden_page.then_some(old[1]);
    // The innermost /Pages reaches the capture depth limit. It either has one page or is
    // empty, so only the first case makes the following leaf's old index unknowable.
    for _ in 0..32 {
        let mut branch = Dict::new();
        branch.set(b"Type".to_vec(), Object::name("Pages"));
        branch.set(b"Count".to_vec(), Object::Int(i64::from(hidden_page)));
        branch.set(b"Kids".to_vec(), Object::Array(child.into_iter().map(Object::Ref).collect()));
        let parent = doc.add(Object::Dict(branch));
        if let Some(child) = child {
            doc.update_dict(child, |d| d.set(b"Parent".to_vec(), Object::Ref(parent))).unwrap();
        }
        child = Some(parent);
    }
    let branch = child.unwrap();
    doc.update_dict(branch, |d| d.set(b"Parent".to_vec(), Object::Ref(root))).unwrap();
    doc.update_dict(root, |d| {
        d.set(b"Kids".to_vec(), Object::Array(vec![Object::Ref(old[0]), Object::Ref(branch), Object::Ref(old[2])]));
        d.set(b"Count".to_vec(), Object::Int(if hidden_page { 3 } else { 2 }));
    })
    .unwrap();
    let tpl = crate::script::template_of(&doc).unwrap();
    (doc, tpl, prefix, prefix_before, tail, tail_before)
}

#[test]
fn a_depth_cut_never_relocates_a_later_widget_to_a_guessed_page() {
    let (mut doc, tpl, prefix, prefix_before, tail, _) = deep_page_subtree(true);
    let report = rerender(&mut doc, &tpl).unwrap();
    assert_eq!(report.pages, 3, "all replacement pages still exist");
    ordinary_widget_stays(&doc, prefix, prefix, 0, &prefix_before);
    let destination = pages(&doc).iter().position(|page| annots(&doc, *page).contains(&tail));
    assert!(
        destination.is_none() || destination == Some(2),
        "an uncounted earlier subtree must not shift the later widget to an earlier page: {destination:?}"
    );
    assert!(report.warnings.iter().any(|w| w.contains("widget scan") && w.contains("limit")), "incomplete capture remains disclosed");
}

#[test]
fn an_empty_deep_page_subtree_keeps_the_later_page_index_known() {
    let (mut doc, tpl, prefix, prefix_before, tail, tail_before) = deep_page_subtree(false);
    let report = rerender(&mut doc, &tpl).unwrap();
    ordinary_widget_stays(&doc, prefix, prefix, 0, &prefix_before);
    ordinary_widget_stays(&doc, tail, tail, 1, &tail_before);
    assert!(!report.warnings.iter().any(|w| w.contains("widget scan")), "an empty subtree hides no pages");
}

#[test]
fn a_child_budget_cut_never_relocates_a_later_widget_to_a_guessed_page() {
    let (mut doc, tpl, prefix, prefix_before, tail, _) = deep_page_subtree(true);
    let catalog = doc.get(doc.root().unwrap());
    let root = catalog.as_dict().unwrap().get(b"Pages").and_then(Object::as_ref).unwrap();
    let tree = doc.get(root);
    let kids = tree.as_dict().unwrap().get(b"Kids").unwrap().as_array().unwrap();
    let first = kids[0].as_ref().unwrap();
    let hidden = kids[1].as_ref().unwrap();
    let last = kids[2].as_ref().unwrap();
    // Shared references fill the bounded queue without creating thousands of page objects.
    // The omitted tail holds a distinct page. /Count is deliberately untrustworthy.
    let mut shared = vec![Object::Ref(first); 20_000];
    shared.push(Object::Ref(hidden));
    let mut branch = Dict::new();
    branch.set(b"Type".to_vec(), Object::name("Pages"));
    branch.set(b"Count".to_vec(), Object::Int(0));
    branch.set(b"Kids".to_vec(), Object::Array(shared));
    branch.set(b"Parent".to_vec(), Object::Ref(root));
    let branch = doc.add(Object::Dict(branch));
    doc.update_dict(hidden, |d| d.set(b"Parent".to_vec(), Object::Ref(branch))).unwrap();
    doc.update_dict(root, |d| d.set(b"Kids".to_vec(), Object::Array(vec![Object::Ref(first), Object::Ref(branch), Object::Ref(last)]))).unwrap();
    let report = rerender(&mut doc, &tpl).unwrap();
    assert_eq!(report.pages, 3);
    ordinary_widget_stays(&doc, prefix, prefix, 0, &prefix_before);
    let destination = pages(&doc).iter().position(|page| annots(&doc, *page).contains(&tail));
    assert!(destination.is_none() || destination == Some(2), "a skipped child-array tail must not shift the later widget: {destination:?}");
    assert!(report.warnings.iter().any(|w| w.contains("widget scan") && w.contains("limit")));
}
