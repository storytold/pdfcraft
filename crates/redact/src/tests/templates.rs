//! Page templates kept off the page tree (`/Names /Templates`) are pages no page walk reaches,
//! yet a full save writes them (#7919): Apply Redactions refuses them, and Form fields removes
//! them with what they hold.

use super::surviving_references::full_save_holds;
use super::*;
use crate::sanitize::{Hidden, remove_hidden, scan_only};

/// One visible page drawing `visible`, and the catalog's `/Names` set to `names`; object 7 on is
/// `extra`.
fn with_names(visible: &[u8], names: &str, extra: Vec<Vec<u8>>) -> Document {
    let mut objs = vec![
        format!("<< /Type /Catalog /Pages 2 0 R /Names {names} >>").into_bytes(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_vec(),
        stream("", visible),
        FONT.replace("95 0 R", "6 0 R").into_bytes(),
        widths(),
    ];
    objs.extend(extra);
    pdf(objs)
}

/// A hidden template page (object 7) drawing `text`.
fn template_drawing(text: &[u8]) -> Vec<Vec<u8>> {
    vec![b"<< /Type /Template /MediaBox [0 0 300 200] /Resources << /Font << /F1 5 0 R >> >> /Contents 8 0 R >>".to_vec(), stream("", text)]
}

const MARKED: [f64; 4] = [10.0, 140.0, 200.0, 170.0];

#[test]
fn apply_refuses_a_term_a_hidden_template_repeats() {
    let mut doc = with_names(
        b"BT /F1 12 Tf 20 150 Td (ZQ-ACCT-5521) Tj ET",
        "<< /Templates << /Names [(sheet2) 7 0 R] >> >>",
        template_drawing(b"BT /F1 12 Tf 20 150 Td (Spare sheet ZQ-ACCT-5521) Tj ET"),
    );
    mark(&mut doc, 0, &[MARKED], "");
    let before = doc.clone();
    assert!(matches!(apply(&mut doc, None), Err(RedactError::HiddenTemplates(1))), "the template would keep the term");
    assert_eq!(marks(&doc), marks(&before), "a refused apply changes nothing");
    assert!(content(&doc, 0).contains("ZQ-ACCT-5521"), "a refused apply changes nothing");
}

/// The template shares the marked page's content stream: rewriting the page alone would leave it.
#[test]
fn apply_refuses_a_hidden_template_sharing_the_marked_pages_content() {
    let mut doc = with_names(
        b"BT /F1 12 Tf 20 150 Td (ZQ-ACCT-5521) Tj ET",
        "<< /Templates << /Names [(sheet2) 7 0 R] >> >>",
        vec![b"<< /Type /Page /MediaBox [0 0 300 300] /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>".to_vec()],
    );
    mark(&mut doc, 0, &[MARKED], "");
    assert!(matches!(apply(&mut doc, None), Err(RedactError::HiddenTemplates(1))));
}

/// A page `/Names /Pages` names that the page tree doesn't hold is as hidden as a template; the
/// pages it names in the tree are redacted with the rest.
#[test]
fn apply_refuses_a_named_page_outside_the_page_tree_but_not_one_inside() {
    let outside = || {
        with_names(
            b"BT /F1 12 Tf 20 150 Td (ZQ-ACCT-5521) Tj ET",
            "<< /Pages << /Names [(shown) 3 0 R (spare) 7 0 R] >> >>",
            template_drawing(b"BT /F1 12 Tf 20 150 Td (Spare sheet ZQ-ACCT-5521) Tj ET"),
        )
    };
    let mut doc = outside();
    mark(&mut doc, 0, &[MARKED], "");
    assert!(matches!(apply(&mut doc, None), Err(RedactError::HiddenTemplates(1))));

    let mut doc = with_names(b"BT /F1 12 Tf 20 150 Td (ZQ-ACCT-5521) Tj ET", "<< /Pages << /Names [(shown) 3 0 R] >> >>", vec![]);
    mark(&mut doc, 0, &[MARKED], "");
    apply(&mut doc, None).expect("a named page in the page tree is redacted like any other");
    assert!(!full_save_holds(&doc, b"ZQ-ACCT-5521"));
}

/// Remove hidden information's Form fields (and so Sanitize) counts the template and takes it out
/// of the file, with the text it draws.
#[test]
fn form_fields_removes_a_hidden_template_and_its_text() {
    let mut doc = with_names(
        b"BT /F1 12 Tf 20 150 Td (Public) Tj ET",
        "<< /Templates << /Names [(sheet2) 7 0 R] >> >>",
        template_drawing(b"BT /F1 12 Tf 20 150 Td (Spare sheet ZQ-ACCT-5521) Tj ET"),
    );
    assert!(full_save_holds(&doc, b"ZQ-ACCT-5521"), "the template is written before the removal");
    assert_eq!(scan_only(&doc, &[Hidden::FormFields])[0].1, 1, "the template is counted");
    let removed = remove_hidden(&mut doc, &[Hidden::FormFields]).unwrap();
    assert!(removed.contains(&(Hidden::FormFields, 1)), "{removed:?}");
    assert!(!full_save_holds(&doc, b"ZQ-ACCT-5521"), "the template's text is still in the file");
    assert!(content(&doc, 0).contains("Public"), "the visible page stays");
}

/// A Password field whose widget sits on a hidden template: Form fields leaves no copy of its value.
#[test]
fn a_password_on_a_hidden_template_leaves_with_form_fields() {
    let mut doc = with_names(
        b"BT /F1 12 Tf 20 150 Td (Public) Tj ET",
        "<< /Templates << /Names [(t1) 7 0 R] >> >> /AcroForm << /Fields [8 0 R] >>",
        vec![
            b"<< /Type /Template /MediaBox [0 0 300 200] /Annots [8 0 R] >>".to_vec(),
            b"<< /Type /Annot /Subtype /Widget /FT /Tx /Ff 8192 /T (vpw) /V (TYPEDPW8842) /P 7 0 R /Rect [10 10 100 30] >>".to_vec(),
        ],
    );
    assert!(full_save_holds(&doc, b"TYPEDPW8842"), "the value is written before the removal");
    remove_hidden(&mut doc, &[Hidden::FormFields]).unwrap();
    assert!(!full_save_holds(&doc, b"TYPEDPW8842"), "the password value is still in the file");
}

/// A hostile `/Templates` tree: many kids, each naming one shared `/Names` array of many pairs.
/// Its values cost the walk as its nodes do, so it is read within the budget rather than once per
/// kid, and the template it names still counts, so Apply refuses it.
#[test]
fn kids_sharing_one_long_names_array_are_read_within_the_budget() {
    const KIDS: usize = 400;
    const PAIRS: usize = 400;
    let pairs: Vec<String> = (0..PAIRS).map(|i| format!("(t{i}) 7 0 R")).collect();
    let kids: Vec<String> = (0..KIDS).map(|i| format!("{} 0 R", 11 + i)).collect();
    let mut extra = template_drawing(b"BT /F1 12 Tf 20 150 Td (Spare sheet) Tj ET");
    extra.push(format!("[{}]", pairs.join(" ")).into_bytes());
    extra.push(format!("<< /Kids [{}] >>", kids.join(" ")).into_bytes());
    extra.extend((0..KIDS).map(|_| b"<< /Names 9 0 R >>".to_vec()));
    let doc = with_names(b"BT /F1 12 Tf 20 150 Td (Public) Tj ET", "<< /Templates 10 0 R >>", extra);
    let (n, _) = crate::sanitize::hidden_templates(&doc);
    assert!(n > 0, "the template still counts");
    assert!(n < KIDS * PAIRS, "every kid's copy of the shared array was read: {n}");
}

/// [`saved_named_pages`] of the `/Names /Pages` tree.
fn saved_page_names(doc: &Document) -> Vec<(Vec<u8>, bool)> {
    saved_named_pages(doc, b"Pages")
}

/// The names a full save of `doc` keeps in the tree at `/Names` `key`, read back from the file, each
/// with whether it names a page of the reopened page tree.
fn saved_named_pages(doc: &Document, key: &[u8]) -> Vec<(Vec<u8>, bool)> {
    let saved = Document::open(Arc::new(write_full(doc, &SaveOptions::default()).unwrap())).unwrap();
    let pages: Vec<_> = pdfcraft_model::pages(&saved).into_iter().map(|p| p.obj).collect();
    let root = saved.root().unwrap();
    let catalog = saved.get(root).as_dict().cloned().unwrap();
    let Some(names) = catalog.get(b"Names").map(|n| saved.resolve(n)).and_then(|n| n.as_dict().cloned()) else { return vec![] };
    let Some(tree) = names.get(key).map(|t| saved.resolve(t)).and_then(|t| t.as_dict().cloned()) else { return vec![] };
    let mut found = Vec::new();
    crate::sanitize::name_tree_values(&saved, &tree, &mut |k, v| {
        let key = saved.resolve(k).as_string().map(|s| s.bytes.clone()).unwrap_or_default();
        found.push((key, v.as_ref().is_some_and(|r| pages.contains(&r))));
    });
    found
}

/// One `/Names /Pages` tree naming a visible page and a page kept off the page tree: Form fields
/// takes out the hidden page and its name, and the visible page keeps its name through a full save.
#[test]
fn form_fields_keeps_the_name_of_a_visible_page_sharing_the_tree_with_a_hidden_one() {
    let mut doc = with_names(
        b"BT /F1 12 Tf 20 150 Td (Public) Tj ET",
        "<< /Pages << /Names [(shown) 3 0 R (spare) 7 0 R] >> >>",
        template_drawing(b"BT /F1 12 Tf 20 150 Td (Spare sheet ZQ-ACCT-5521) Tj ET"),
    );
    let before = saved_page_names(&doc);
    assert!(before.iter().any(|(k, _)| k == b"spare"), "the hidden page is named before the removal: {before:?}");
    remove_hidden(&mut doc, &[Hidden::FormFields]).unwrap();
    let after = saved_page_names(&doc);
    assert!(after.contains(&(b"shown".to_vec(), true)), "the visible page lost its name: {after:?}");
    assert!(!after.iter().any(|(k, _)| k == b"spare"), "the hidden page is still named: {after:?}");
    assert!(!full_save_holds(&doc, b"ZQ-ACCT-5521"), "the hidden page's text is still in the file");
}

/// A `/Templates` entry naming a page the page tree holds isn't hidden: Apply redacts that page
/// with the rest.
#[test]
fn a_template_entry_naming_a_page_in_the_tree_is_not_hidden() {
    let mut doc = with_names(b"BT /F1 12 Tf 20 150 Td (ZQ-ACCT-5521) Tj ET", "<< /Templates << /Names [(shown) 3 0 R] >> >>", vec![]);
    assert_eq!(crate::sanitize::hidden_templates(&doc).0, 0);
    mark(&mut doc, 0, &[MARKED], "");
    apply(&mut doc, None).expect("a page in the page tree is redacted like any other");
    assert!(!full_save_holds(&doc, b"ZQ-ACCT-5521"));
}

/// A `/Names /Pages` tree too large to read whole (a kid naming a hidden page, then kids sharing
/// one long `/Names` array naming the visible page): Apply refuses it, counting the cut as one more, and Form
/// fields removes the tree whole with the hidden page, leaving the visible page.
#[test]
fn a_named_pages_tree_cut_by_the_budget_is_refused_and_removed_whole() {
    const KIDS: usize = 400;
    const PAIRS: usize = 400;
    let pairs: Vec<String> = (0..PAIRS).map(|i| format!("(p{i}) 3 0 R")).collect();
    let kids: Vec<String> = (0..KIDS).map(|i| format!("{} 0 R", 11 + i)).collect();
    let mut extra = template_drawing(b"BT /F1 12 Tf 20 150 Td (Spare sheet ZQ-CUT-6610) Tj ET");
    extra.push(format!("[{}]", pairs.join(" ")).into_bytes());
    extra.push(format!("<< /Kids [{}] >>", kids.join(" ")).into_bytes());
    // The first kid names the hidden page; the rest share one long array naming the visible one.
    extra.push(b"<< /Names [(spare) 7 0 R] >>".to_vec());
    extra.extend((1..KIDS).map(|_| b"<< /Names 9 0 R >>".to_vec()));
    let doc = with_names(b"BT /F1 12 Tf 20 150 Td (Public) Tj ET", "<< /Pages 10 0 R >>", extra);
    assert_eq!(crate::sanitize::hidden_templates(&doc), (2, true), "the hidden page and the cut");
    let mut marked = doc.clone();
    mark(&mut marked, 0, &[MARKED], "");
    assert!(matches!(apply(&mut marked, None), Err(RedactError::HiddenTemplates(2))));
    let mut doc = doc;
    remove_hidden(&mut doc, &[Hidden::FormFields]).unwrap();
    assert!(!full_save_holds(&doc, b"ZQ-CUT-6610"), "the hidden page's text is still in the file");
    assert!(saved_page_names(&doc).is_empty(), "the tree is removed whole");
    assert!(content(&doc, 0).contains("Public"), "the visible page stays");
}

/// A template page (object 7) drawing `TPLSECRET7731`, with a text field's widget (object 9)
/// holding `TPLVALUE7731`; `extra` from object 10 on. `catalog` is added to the catalog after
/// `/Names`, which holds `names` and the `/Templates` tree.
fn tagged_template(names: &str, catalog: &str, extra: Vec<Vec<u8>>) -> Document {
    let mut objs = vec![
        b"<< /Type /Page /MediaBox [0 0 300 200] /Resources << /Font << /F1 5 0 R >> >> /Contents 8 0 R /Annots [9 0 R] >>".to_vec(),
        stream("", b"BT /F1 12 Tf 20 150 Td (TPLSECRET7731) Tj ET"),
        b"<< /Type /Annot /Subtype /Widget /FT /Tx /T (t1) /V (TPLVALUE7731) /P 7 0 R /Rect [10 10 100 30] >>".to_vec(),
    ];
    objs.extend(extra);
    with_names(b"BT /F1 12 Tf 20 150 Td (Public) Tj ET", &format!("<< /Templates << /Names [(t1) 7 0 R] >> {names} >> {catalog}"), objs)
}

/// A removal of hidden information, as [`remove_hidden`] and Sanitize run it.
type Removal = fn(&mut Document) -> Result<Vec<(Hidden, usize)>, RedactError>;

/// Form fields alone, and Sanitize.
fn template_removals() -> [(&'static str, Removal); 2] {
    [("form fields", |doc| remove_hidden(doc, &[Hidden::FormFields])), ("sanitize", crate::sanitize::sanitize)]
}

/// Whether neither the template's text nor its field's value is in a full save of `doc`.
fn template_gone(doc: &Document) -> bool {
    !full_save_holds(doc, b"TPLSECRET7731") && !full_save_holds(doc, b"TPLVALUE7731")
}

/// A structure element tags the template's widget through an object reference (`/OBJR`): the
/// reference goes with the template, which leaves the file.
#[test]
fn a_template_whose_widget_a_structure_element_tags_leaves_the_file() {
    for (name, remove) in template_removals() {
        let mut doc = tagged_template(
            "",
            "/StructTreeRoot 10 0 R /MarkInfo << /Marked true >>",
            vec![
                b"<< /Type /StructTreeRoot /K [11 0 R] >>".to_vec(),
                b"<< /Type /StructElem /S /Form /P 10 0 R /K << /Type /OBJR /Obj 9 0 R >> >>".to_vec(),
            ],
        );
        assert!(!template_gone(&doc), "{name}: the template is written before the removal");
        remove(&mut doc).unwrap();
        assert!(template_gone(&doc), "{name}: the structure element kept the template");
    }
}

/// A structure element's `/Pg` names the template page: nothing cleans that reference, so the
/// removal refuses, naming the element, rather than report the template gone.
#[test]
fn a_template_a_structure_elements_page_names_refuses_the_removal() {
    for (name, remove) in template_removals() {
        let mut doc = tagged_template(
            "",
            "/StructTreeRoot 10 0 R /MarkInfo << /Marked true >>",
            vec![b"<< /Type /StructTreeRoot /K [11 0 R] >>".to_vec(), b"<< /Type /StructElem /S /P /P 10 0 R /Pg 7 0 R /K 0 >>".to_vec()],
        );
        let refused = remove(&mut doc);
        assert!(matches!(refused, Err(RedactError::TemplateKept { template: 7, by: Some(11) })), "{name}: {refused:?}");
    }
}

/// A bookmark goes to the template page: it loses that destination, and the template leaves the
/// file.
#[test]
fn a_template_a_bookmark_goes_to_leaves_the_file() {
    for (name, remove) in template_removals() {
        let mut doc = tagged_template(
            "",
            "/Outlines 10 0 R",
            vec![
                b"<< /Type /Outlines /First 11 0 R /Last 11 0 R /Count 1 >>".to_vec(),
                b"<< /Title (Spare sheet) /Parent 10 0 R /Dest [7 0 R /Fit] >>".to_vec(),
            ],
        );
        remove(&mut doc).unwrap();
        assert!(template_gone(&doc), "{name}: the bookmark kept the template");
        assert!(content(&doc, 0).contains("Public"), "{name}: the visible page stays");
    }
}

/// A named destination opens the template page, another the visible page: the first goes with the
/// template, which leaves the file, and the second stays.
#[test]
fn a_template_a_named_destination_opens_leaves_the_file() {
    for (name, remove) in template_removals() {
        let mut doc = tagged_template("/Dests << /Names [(HOMEDESTNAME) [3 0 R /Fit] (SPAREDESTNAME) [7 0 R /Fit]] >>", "", vec![]);
        remove(&mut doc).unwrap();
        assert!(template_gone(&doc), "{name}: the named destination kept the template");
        assert!(!full_save_holds(&doc, b"SPAREDESTNAME"), "{name}: the template's destination is still named");
        assert!(full_save_holds(&doc, b"HOMEDESTNAME"), "{name}: the visible page's destination stays");
    }
}

/// As [`a_named_pages_tree_cut_by_the_budget_is_refused_and_removed_whole`], with the hidden page
/// (object 7) named past where the budget stops, so the count doesn't see it, and a structure
/// element (object 412) naming it as its `/Pg`: the removal is refused, as it is for a template
/// the count sees, rather than reported done with the page still in the file.
#[test]
fn a_page_past_the_budget_a_structure_element_names_refuses_the_removal() {
    const KIDS: usize = 400;
    const PAIRS: usize = 400;
    let pairs: Vec<String> = (0..PAIRS).map(|i| format!("(p{i}) 3 0 R")).collect();
    let kids: Vec<String> = (0..KIDS).map(|i| format!("{} 0 R", 11 + i)).collect();
    let mut extra = template_drawing(b"BT /F1 12 Tf 20 150 Td (Spare sheet ZQ-CUT-6610) Tj ET");
    extra.push(format!("[{}]", pairs.join(" ")).into_bytes());
    extra.push(format!("<< /Kids [{}] >>", kids.join(" ")).into_bytes());
    extra.extend((1..KIDS).map(|_| b"<< /Names 9 0 R >>".to_vec()));
    extra.push(b"<< /Names [(spare) 7 0 R] >>".to_vec());
    extra.push(b"<< /Type /StructTreeRoot /K [412 0 R] >>".to_vec());
    extra.push(b"<< /Type /StructElem /S /P /P 411 0 R /Pg 7 0 R /K 0 >>".to_vec());
    let doc = with_names(b"BT /F1 12 Tf 20 150 Td (Public) Tj ET", "<< /Pages 10 0 R >> /StructTreeRoot 411 0 R", extra);
    assert_eq!(crate::sanitize::hidden_templates(&doc), (1, true), "only the cut is counted");
    for (name, remove) in template_removals() {
        let mut doc = doc.clone();
        let refused = remove(&mut doc);
        assert!(matches!(refused, Err(RedactError::TemplateKept { template: 7, by: Some(412) })), "{name}: {refused:?}");
    }
}

/// A link written in place in the visible page's `/Annots` goes to the template: it loses that
/// destination, as an indirect one does, and the template leaves the file.
#[test]
fn a_template_a_link_written_in_place_goes_to_leaves_the_file() {
    for (name, remove) in template_removals() {
        let mut doc = tagged_template("", "", vec![]);
        let link = pdfcraft_cos::Object::Array(vec![pdfcraft_cos::Object::Dict({
            let mut d = pdfcraft_cos::Dict::new();
            d.set(b"Subtype".to_vec(), pdfcraft_cos::Object::Name(b"Link".to_vec()));
            d.set(b"Rect".to_vec(), pdfcraft_cos::Object::Array([0, 0, 10, 10].into_iter().map(pdfcraft_cos::Object::Int).collect()));
            d.set(
                b"Dest".to_vec(),
                pdfcraft_cos::Object::Array(vec![
                    pdfcraft_cos::Object::Ref(pdfcraft_cos::ObjRef::new(7, 0)),
                    pdfcraft_cos::Object::Name(b"Fit".to_vec()),
                ]),
            );
            d
        })]);
        doc.update_dict(pdfcraft_cos::ObjRef::new(3, 0), |p| p.set(b"Annots".to_vec(), link.clone())).unwrap();
        assert!(!template_gone(&doc), "{name}: the template is written before the removal");
        remove(&mut doc).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(template_gone(&doc), "{name}: the link kept the template");
    }
}

/// A `/Templates` tree nested deeper than it is read names, past the cut, a template with no
/// `/Type`, `/MediaBox` or `/Contents` (object 7), only a widget holding a value; a structure
/// element (object 10) names it as its `/Pg`. Nothing tells it from any other dictionary, so the
/// removal must refuse rather than report the template gone while it stays in the file.
#[test]
fn a_typeless_template_past_a_depth_cut_a_structure_element_names_refuses_the_removal() {
    const LEVELS: u32 = 40;
    let first = 11;
    let mut extra = vec![
        b"<< /Annots [9 0 R] /Resources << /Font << /F1 5 0 R >> >> >>".to_vec(),
        b"<< /Type /StructTreeRoot /K [10 0 R] >>".to_vec(),
        b"<< /Type /Annot /Subtype /Widget /FT /Tx /T (t1) /V (TYPELESSVAL7) /Rect [10 10 100 30] >>".to_vec(),
        b"<< /Type /StructElem /S /P /P 8 0 R /Pg 7 0 R /K 0 >>".to_vec(),
    ];
    for n in first..first + LEVELS {
        extra.push(format!("<< /Kids [{} 0 R] >>", n + 1).into_bytes());
    }
    extra.push(b"<< /Names [(t) 7 0 R] >>".to_vec());
    let doc = with_names(b"BT /F1 12 Tf 20 150 Td (Public) Tj ET", &format!("<< /Templates {first} 0 R >> /StructTreeRoot 8 0 R"), extra);
    assert_eq!(crate::sanitize::hidden_templates(&doc), (1, false), "only the cut is counted");
    for (name, remove) in template_removals() {
        let mut doc = doc.clone();
        let refused = remove(&mut doc);
        assert!(matches!(refused, Err(RedactError::TemplateKept { .. })), "{name}: {refused:?}");
    }
}

/// A template written in place in the `/Templates` tree lists a widget (object 9) of a field
/// (object 10) holding a value, and a structure element tags the widget through an object
/// reference (`/OBJR`). The reference goes with the template, as it does for one held by
/// reference, and the value leaves the file.
#[test]
fn a_template_written_in_place_whose_widget_a_structure_element_tags_leaves_the_file() {
    for (name, remove) in template_removals() {
        let mut doc = with_names(
            b"BT /F1 12 Tf 20 150 Td (Public) Tj ET",
            "<< /Templates << /Names [(t) << /Type /Template /MediaBox [0 0 300 200] /Annots [9 0 R] >>] >> >> /AcroForm << /Fields [10 0 R] >> /StructTreeRoot 7 0 R /MarkInfo << /Marked true >>",
            vec![
                b"<< /Type /StructTreeRoot /K [8 0 R] >>".to_vec(),
                b"<< /Type /StructElem /S /Form /P 7 0 R /K << /Type /OBJR /Obj 9 0 R >> >>".to_vec(),
                b"<< /Type /Annot /Subtype /Widget /Parent 10 0 R /Rect [10 10 100 30] >>".to_vec(),
                b"<< /FT /Tx /T (t1) /V (INLINEVAL7) /Kids [9 0 R] >>".to_vec(),
            ],
        );
        assert!(full_save_holds(&doc, b"INLINEVAL7"), "{name}: the value is written before the removal");
        remove(&mut doc).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(!full_save_holds(&doc, b"INLINEVAL7"), "{name}: the structure element kept the template's widget");
    }
}

/// A hostile `/Templates` tree: kids sharing one `/Names` array whose values are templates written
/// in place, each listing the same annotations, held by reference (one shared array, object 8) or
/// written in place. Counting the templates, as every Apply does, reads none of those annotations,
/// and Form fields reads the shared array once, not once per value, and stops reading arrays
/// written in place within a budget rather than once per value.
#[test]
fn templates_sharing_their_annotations_are_read_without_repeating_the_work() {
    const KIDS: usize = 400;
    const PAIRS: usize = 400;
    const ANNOTS: usize = 100;
    let list = format!("[{}]", vec!["9 0 R"; ANNOTS].join(" "));
    for (spelling, annots) in [("held by reference", "8 0 R".to_string()), ("written in place", list.clone())] {
        let pairs: Vec<String> = (0..PAIRS).map(|i| format!("(t{i}) << /Annots {annots} >>")).collect();
        let kids: Vec<String> = (0..KIDS).map(|i| format!("{} 0 R", 11 + i)).collect();
        let mut extra = vec![
            format!("[{}]", pairs.join(" ")).into_bytes(),
            list.clone().into_bytes(),
            b"<< /Type /Annot /Subtype /Widget /FT /Tx /T (t1) /V (SHAREDVAL9) /Rect [10 10 100 30] >>".to_vec(),
            format!("<< /Kids [{}] >>", kids.join(" ")).into_bytes(),
        ];
        extra.extend((0..KIDS).map(|_| b"<< /Names 7 0 R >>".to_vec()));
        let mut doc = with_names(b"BT /F1 12 Tf 20 150 Td (Public) Tj ET", "<< /Templates 10 0 R >>", extra);
        let before = crate::annot_entries_read();
        assert!(crate::sanitize::hidden_templates(&doc).0 > 0, "{spelling}: the templates count");
        let read = crate::annot_entries_read() - before;
        assert!(read <= ANNOTS, "{spelling}: counting the templates read {read} annotation entries");
        let before = crate::annot_entries_read();
        remove_hidden(&mut doc, &[Hidden::FormFields]).unwrap_or_else(|e| panic!("{spelling}: {e}"));
        let read = crate::annot_entries_read() - before;
        // The shared array once; arrays written in place, fewer entries than the tree lists values.
        let bound = if annots == list { KIDS * PAIRS } else { ANNOTS };
        assert!(read <= bound, "{spelling}: the removal read {read} annotation entries");
        assert!(!full_save_holds(&doc, b"SHAREDVAL9"), "{spelling}: the templates' widget is still in the file");
    }
}

/// As [`a_typeless_template_past_a_depth_cut_a_structure_element_names_refuses_the_removal`], but
/// what keeps the template (object 7) is the visible page itself: a link written in its `/Annots`
/// goes to the template, an annotation there names the template as its page (`/P`), or a form it
/// draws does. The page tree reaching the template doesn't make it shown: the removal must take it
/// out of the file or refuse, never report it gone while its widget's value stays.
#[test]
fn a_typeless_template_past_a_depth_cut_a_visible_page_points_at_leaves_or_refuses() {
    const LEVELS: u32 = 40;
    let first = 11;
    use pdfcraft_cos::{Dict, ObjRef, Object};
    let template = || Object::Ref(ObjRef::new(7, 0));
    // An appearance shown under the state /A: the form (object 8) is drawn, its own /P is not.
    let mut states = Dict::new();
    states.set(b"A".to_vec(), Object::Ref(ObjRef::new(8, 0)));
    let mut appearance = Dict::new();
    appearance.set(b"N".to_vec(), Object::Dict(states));
    let holders = [
        ("a link's destination", b"Link".as_slice(), b"Dest".as_slice(), Object::Array(vec![template(), Object::Name(b"Fit".to_vec())])),
        ("an annotation's page", b"Square".as_slice(), b"P".as_slice(), template()),
        ("the page an appearance names", b"Square".as_slice(), b"AP".as_slice(), Object::Dict(appearance)),
    ];
    for (holder, subtype, key, value) in holders {
        let mut extra = vec![
            b"<< /Annots [9 0 R] /Resources << /Font << /F1 5 0 R >> >> >>".to_vec(),
            stream("/Type /XObject /Subtype /Form /BBox [0 0 1 1] /P 7 0 R", b""),
            b"<< /Type /Annot /Subtype /Widget /FT /Tx /T (t1) /V (LINKEDVAL7) /Rect [10 10 100 30] >>".to_vec(),
            b"null".to_vec(),
        ];
        for n in first..first + LEVELS {
            extra.push(format!("<< /Kids [{} 0 R] >>", n + 1).into_bytes());
        }
        extra.push(b"<< /Names [(t) 7 0 R] >>".to_vec());
        let doc = with_names(b"BT /F1 12 Tf 20 150 Td (Public) Tj ET", &format!("<< /Templates {first} 0 R >>"), extra);
        let mut annot = Dict::new();
        annot.set(b"Subtype".to_vec(), Object::Name(subtype.to_vec()));
        annot.set(b"Rect".to_vec(), Object::Array([0, 0, 10, 10].into_iter().map(Object::Int).collect()));
        annot.set(key.to_vec(), value);
        let annots = Object::Array(vec![Object::Dict(annot)]);
        for (name, remove) in template_removals() {
            let mut doc = doc.clone();
            doc.update_dict(ObjRef::new(3, 0), |p| p.set(b"Annots".to_vec(), annots.clone())).unwrap();
            assert!(full_save_holds(&doc, b"LINKEDVAL7"), "{name}, {holder}: the value is written before the removal");
            match remove(&mut doc) {
                Ok(_) => assert!(!full_save_holds(&doc, b"LINKEDVAL7"), "{name}, {holder}: reported done with the template kept"),
                Err(e) => assert!(matches!(e, RedactError::TemplateKept { .. }), "{name}, {holder}: {e:?}"),
            }
        }
    }
}

/// A `/Templates` tree nested deeper than it is read names, past the cut, a template (object 7)
/// sharing an object (object 8) with the visible page, which has it under a name spelled like a
/// key that points at something (`/A`, `/P`, `/Dest`). There it is a name the file chose, so the
/// shared object counts as shown: the removal takes the template out and doesn't refuse.
#[test]
fn a_template_sharing_what_the_page_names_like_a_pointer_leaves_the_file() {
    const LEVELS: u32 = 40;
    let first = 11;
    use pdfcraft_cos::ObjRef;
    let null = || b"null".to_vec();
    let type3 = b"<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1 1] /FontMatrix [1 0 0 1 0 0] /CharProcs << /A 8 0 R >> \
        /Encoding << /Differences [65 /A] >> /FirstChar 65 /LastChar 65 /Widths [1] >>";
    let own_font = stream("/Subtype /Form /BBox [0 0 1 1] /Resources << /Font << /A 8 0 R >> >>", b"");
    // What the page and the template both have beside the font /F1 in their resources, their
    // annotations, and object 9, which some of it goes through.
    let square = "/Annots [<< /Type /Annot /Subtype /Square /Rect [0 0 10 10] /AS /A /AP << /N << /A 8 0 R >> >> >>]";
    let shared: [(&str, &str, &str, Vec<u8>); 8] = [
        ("a font", "/Font << /F1 5 0 R /A 8 0 R >>", "", null()),
        ("a form", "/XObject << /P 8 0 R >>", "", null()),
        ("a property list", "/Properties 9 0 R", "", b"<< /Dest 8 0 R >>".to_vec()),
        ("an artifact's description", "/Properties << /MC0 9 0 R >>", "", b"<< /Type /Pagination /Contents (Page 1) >>".to_vec()),
        ("a form's own font", "/XObject << /X0 9 0 R >>", "", own_font),
        ("a Type 3 glyph", "/Font << /F1 5 0 R /T3 9 0 R >>", "", type3.to_vec()),
        ("a colorant", "/ColorSpace << /CS0 [/DeviceN [/A] /DeviceGray 6 0 R << /Colorants << /A 8 0 R >> >>] >>", "", null()),
        ("an appearance state", "", square, null()),
    ];
    for (what, resources, annots, nine) in shared {
        let font = if resources.contains("/Font") { "" } else { "/Font << /F1 5 0 R >>" };
        let template = format!("<< /Resources << {font} {resources} >> {annots} /Note (TPLNAMED7) >>");
        // What the map that names it holds: a form isn't a font or a property list.
        let part = match what {
            "a font" | "a form's own font" => b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(),
            "a property list" => b"<< /Type /OCG /Name (Layer) >>".to_vec(),
            _ => stream("/Type /XObject /Subtype /Form /BBox [0 0 1 1]", b""),
        };
        let mut extra = vec![template.into_bytes(), part, nine, null()];
        for n in first..first + LEVELS {
            extra.push(format!("<< /Kids [{} 0 R] >>", n + 1).into_bytes());
        }
        extra.push(b"<< /Names [(t) 7 0 R] >>".to_vec());
        // The page draws the forms, which would be unlinked as undrawn before the check otherwise.
        let visible = b"/P Do /X0 Do BT /F1 12 Tf 20 150 Td (Public) Tj ET";
        let doc = with_names(visible, &format!("<< /Templates {first} 0 R >>"), extra);
        let template = doc.get(ObjRef::new(7, 0)).as_dict().unwrap().clone();
        for (name, remove) in template_removals() {
            let mut doc = doc.clone();
            doc.update_dict(ObjRef::new(3, 0), |p| {
                for key in [b"Resources".as_slice(), b"Annots"] {
                    if let Some(v) = template.get(key) {
                        p.set(key.to_vec(), v.clone());
                    }
                }
            })
            .unwrap();
            assert!(full_save_holds(&doc, b"TPLNAMED7"), "{name}, {what}: the template is written before the removal");
            remove(&mut doc).unwrap_or_else(|e| panic!("{name}, {what}: {e}"));
            assert!(!full_save_holds(&doc, b"TPLNAMED7"), "{name}, {what}: the template is still in the file");
        }
    }
}

/// `objects` from object 7 on, with a `/Templates` tree nested deeper than it is read that names
/// object 7 past the cut. `objects` holds exactly four, so the tree starts at object 11.
fn past_a_depth_cut(objects: [Vec<u8>; 4]) -> Document {
    const LEVELS: u32 = 40;
    let first = 11;
    let mut extra = objects.to_vec();
    for n in first..first + LEVELS {
        extra.push(format!("<< /Kids [{} 0 R] >>", n + 1).into_bytes());
    }
    extra.push(b"<< /Names [(t) 7 0 R] >>".to_vec());
    with_names(b"BT /F1 12 Tf 20 150 Td (Public) Tj ET", &format!("<< /Templates {first} 0 R >>"), extra)
}

/// Sets `key` of object `num` to `value`, given in PDF syntax.
fn set_entry(doc: &mut Document, num: u32, key: &str, value: &str) {
    let source = pdf(vec![format!("<< /V {value} >>").into_bytes()]);
    let value = source.get(pdfcraft_cos::ObjRef::new(1, 0)).as_dict().unwrap().get(b"V").unwrap().clone();
    doc.update_dict(pdfcraft_cos::ObjRef::new(num, 0), |d| d.set(key.as_bytes().to_vec(), value)).unwrap();
}

/// A typeless template past a depth cut (object 7), its content stream (object 8) or a widget of
/// it (object 9) is what an entry of the visible page's resources names. A page, an annotation or
/// a content stream is no resource, so the entry doesn't show it: the removal must take the
/// template out of the file or refuse, never report it gone while its text or value stays.
#[test]
fn a_resource_entry_naming_part_of_a_template_past_a_cut_does_not_show_it() {
    let font = "/Font << /F1 5 0 R >>";
    let entries = [
        ("a font", "/Font << /F1 5 0 R /F2 7 0 R >>".to_string()),
        ("a graphics state", format!("{font} /ExtGState << /G0 7 0 R >>")),
        ("a property list", format!("{font} /Properties << /MC0 7 0 R >>")),
        ("a property list's entry", format!("{font} /Properties << /MC0 << /Sheet 7 0 R >> >>")),
        ("a whole map", format!("{font} /ColorSpace 7 0 R")),
        ("a form that is the content", format!("{font} /XObject << /X0 8 0 R >>")),
        ("a pattern that is the content", format!("{font} /Pattern << /P0 8 0 R >>")),
        ("a graphics state that is a widget", format!("{font} /ExtGState << /G0 9 0 R >>")),
        ("a font that is a form", "/Font << /F1 5 0 R /F2 10 0 R >>".to_string()),
        ("a graphics state that is a form", format!("{font} /ExtGState << /G0 10 0 R >>")),
        ("a colour space that is a form", format!("{font} /ColorSpace << /CS0 10 0 R >>")),
        ("a property list that is a form", format!("{font} /Properties << /MC0 10 0 R >>")),
        ("a pattern that is a form", format!("{font} /Pattern << /P0 10 0 R >>")),
        ("a shading that is a form", format!("{font} /Shading << /S0 10 0 R >>")),
        ("a whole map that is a form", format!("{font} /XObject 10 0 R")),
    ];
    let mut kept = Vec::new();
    for (what, resources) in entries {
        // The widget the graphics state names is an object of its own; else it is written in place,
        // so only the template itself (or its content) can give it away.
        let widget = "<< /Subtype /Widget /FT /Tx /T (t1) /V (TPLVALUE7731) /Rect [10 10 100 30] >>";
        let listed = if resources.contains("9 0 R") { "9 0 R" } else { widget };
        let doc = past_a_depth_cut([
            format!("<< /Contents 8 0 R /Annots [{listed}] /Resources << /XObject << /X0 10 0 R >> >> >>").into_bytes(),
            stream("", b"BT /F1 12 Tf 20 150 Td (TPLSECRET7731) Tj ET"),
            widget.as_bytes().to_vec(),
            stream("/Type /XObject /Subtype /Form /BBox [0 0 9 9]", b"BT /F1 12 Tf 1 1 Td (TPLSECRET7731) Tj ET"),
        ]);
        for (name, remove) in template_removals() {
            let mut doc = doc.clone();
            set_entry(&mut doc, 3, "Resources", &format!("<< {resources} >>"));
            match remove(&mut doc) {
                Ok(_) if template_gone(&doc) => {}
                Ok(_) => kept.push(format!("{name}, {what}")),
                Err(e) => assert!(matches!(e, RedactError::TemplateKept { .. }), "{name}, {what}: {e:?}"),
            }
        }
    }
    assert!(kept.is_empty(), "reported done with the template kept: {kept:#?}");
}

/// Only another application's private data (`/PieceInfo`) names the template. Form fields alone
/// leaves that data, so it refuses; a removal that takes private data too takes the template out.
#[test]
fn a_template_only_private_data_names_leaves_when_that_goes_too() {
    let doc = || tagged_template("", "/PieceInfo << /App << /LastModified (D:20260101) /Private 7 0 R >> >>", vec![]);
    let refused = remove_hidden(&mut doc(), &[Hidden::FormFields]);
    assert!(matches!(refused, Err(RedactError::TemplateKept { template: 7, .. })), "private data stays, and the template with it: {refused:?}");
    let both: [(&str, Removal); 3] = [
        ("form fields, then private data", |doc| remove_hidden(doc, &[Hidden::FormFields, Hidden::PrivateData])),
        ("private data, then form fields", |doc| remove_hidden(doc, &[Hidden::PrivateData, Hidden::FormFields])),
        ("sanitize", crate::sanitize::sanitize),
    ];
    for (name, remove) in both {
        let mut doc = doc();
        remove(&mut doc).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(template_gone(&doc), "{name}: the template is still in the file");
    }
}

/// The template page goes, but something else in the document names what only it draws: its
/// content stream (object 8), its widget's appearance (object 11) or an image or form of it
/// (object 10). The removal refuses, whether the template is held by reference or written in
/// place in the tree, rather than report the text gone while a full save writes it.
#[test]
fn a_templates_content_something_else_keeps_refuses_the_removal() {
    let page = "<< /Type /Page /MediaBox [0 0 300 200] /Resources << /Font << /F1 5 0 R >> /XObject << /X0 10 0 R >> >> /Contents 8 0 R \
        /Annots [9 0 R] >>";
    let held = [
        ("a content stream the catalog names", 1, "Custom", "[8 0 R]"),
        ("a content stream a visible page's font entry names", 3, "Resources", "<< /Font << /F1 5 0 R /F2 8 0 R >> >>"),
        ("a form a visible page points at", 3, "Custom", "<< /Form 10 0 R >>"),
        ("a named appearance", 1, "Names", "<< /AP << /Names [(stamp) 11 0 R] >> /Templates TREE >>"),
    ];
    let mut kept = Vec::new();
    for (template, seven) in [("7 0 R", page), (page, "null")] {
        for (what, num, key, value) in held {
            let tree = format!("<< /Names [(t1) {template}] >>");
            let mut doc = with_names(
                b"BT /F1 12 Tf 20 150 Td (Public) Tj ET",
                &format!("<< /Templates {tree} >>"),
                vec![
                    seven.as_bytes().to_vec(),
                    stream("", b"BT /F1 12 Tf 20 150 Td (TPLSECRET7731) Tj ET"),
                    b"<< /Type /Annot /Subtype /Widget /FT /Tx /T (t1) /V (TPLVALUE7731) /Rect [10 10 100 30] /AP << /N 11 0 R >> >>".to_vec(),
                    stream("/Type /XObject /Subtype /Form /BBox [0 0 9 9]", b"BT /F1 12 Tf 1 1 Td (TPLSECRET7731) Tj ET"),
                    stream("/Type /XObject /Subtype /Form /BBox [0 0 9 9]", b"BT /F1 12 Tf 1 1 Td (TPLVALUE7731) Tj ET"),
                ],
            );
            assert_eq!(crate::sanitize::hidden_templates(&doc).0, 1, "{what}: the trees are read whole");
            set_entry(&mut doc, num, key, &value.replace("TREE", &tree));
            for (name, remove) in template_removals() {
                match remove(&mut doc.clone()) {
                    Err(RedactError::TemplateKept { .. }) => {}
                    other => kept.push(format!("{name}, {what}, template {template:.5}: {other:?}")),
                }
            }
        }
    }
    assert!(kept.is_empty(), "not refused: {kept:#?}");
}

/// What a template shares with the rest of the document isn't the template's to take: content and
/// a form the visible page draws too, a layer the catalog lists, an ICC profile the output intent
/// uses. The template leaves the file and the removal doesn't refuse.
#[test]
fn a_template_sharing_content_a_layer_and_a_profile_leaves_the_file() {
    let resources = "<< /Font << /F1 5 0 R >> /XObject << /X0 8 0 R >> /Properties << /MC0 9 0 R >> /ColorSpace << /CS0 [/ICCBased 10 0 R] >> >>";
    for (name, remove) in template_removals() {
        let mut doc = with_names(
            b"q /X0 Do Q BT /F1 12 Tf 20 150 Td (Public) Tj ET",
            "<< /Templates << /Names [(t1) 7 0 R] >> >>",
            vec![
                format!("<< /Type /Page /MediaBox [0 0 300 200] /Resources {resources} /Contents [4 0 R 11 0 R] >>").into_bytes(),
                stream("/Type /XObject /Subtype /Form /BBox [0 0 9 9]", b"BT /F1 12 Tf 1 1 Td (Logo) Tj ET"),
                b"<< /Type /OCG /Name (Layer) >>".to_vec(),
                stream("/N 3", b"profile"),
                stream("", b"BT /F1 12 Tf 20 150 Td (TPLSECRET7731) Tj ET"),
            ],
        );
        set_entry(&mut doc, 3, "Resources", "<< /Font << /F1 5 0 R >> /XObject << /X0 8 0 R >> >>");
        set_entry(&mut doc, 1, "OCProperties", "<< /OCGs [9 0 R] /D << /Order [9 0 R] >> >>");
        set_entry(&mut doc, 1, "OutputIntents", "[<< /Type /OutputIntent /S /GTS_PDFA1 /DestOutputProfile 10 0 R >>]");
        assert!(!template_gone(&doc), "{name}: the template is written before the removal");
        remove(&mut doc).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(template_gone(&doc), "{name}: the template is still in the file");
        assert!(content(&doc, 0).contains("Public"), "{name}: the visible page stays");
        assert!(full_save_holds(&doc, b"Logo"), "{name}: the form the visible page draws stays");
    }
}

/// A link, a bookmark and the document's open action go to the template by the name of a
/// destination: they lose it with the definition, rather than keep a name that opens nothing, or
/// another page when the same name is also in the legacy `/Dests` dictionary. What goes to the
/// visible page by name keeps its destination.
#[test]
fn what_goes_to_a_template_by_name_goes_with_the_named_destination() {
    let remove = |doc: &mut Document| remove_hidden(doc, &[Hidden::FormFields]).unwrap();
    let entry = |doc: &Document, num: u32, key: &[u8]| {
        doc.get(pdfcraft_cos::ObjRef::new(num, 0)).as_dict().unwrap().get(key).map(|v| format!("{:?}", doc.resolve(v)))
    };
    let names = "/Dests << /Names [(HOME) [3 0 R /Fit] (SPARE) [7 0 R /Fit]] >>";
    let catalog = "/Outlines 10 0 R /OpenAction << /S /GoTo /D (SPARE) >> /Dests << /SPARE [3 0 R /Fit] /OLD << /D [7 0 R /Fit] >> >>";
    let mut doc = tagged_template(
        names,
        catalog,
        vec![
            b"<< /Type /Outlines /First 11 0 R /Last 12 0 R /Count 2 >>".to_vec(),
            b"<< /Title (Spare) /Parent 10 0 R /Next 12 0 R /Dest (SPARE) >>".to_vec(),
            b"<< /Title (Home) /Parent 10 0 R /Prev 11 0 R /Dest (HOME) >>".to_vec(),
            b"<< /Type /Annot /Subtype /Link /Rect [0 0 9 9] /A << /S /GoTo /D (SPARE) >> >>".to_vec(),
            b"<< /Type /Annot /Subtype /Link /Rect [9 0 18 9] /Dest /OLD >>".to_vec(),
            b"<< /Type /Annot /Subtype /Link /Rect [18 0 27 9] /A << /S /GoTo /D (HOME) >> >>".to_vec(),
            // Another document's destination of that name isn't this one's.
            b"<< /Type /Annot /Subtype /Link /Rect [27 0 36 9] /A << /S /GoToR /F (other.pdf) /D (SPARE) >> >>".to_vec(),
        ],
    );
    set_entry(&mut doc, 3, "Annots", "[13 0 R 14 0 R 15 0 R 16 0 R]");
    let kept: [(u32, &[u8]); 3] = [(12, b"Dest"), (15, b"A"), (16, b"A")];
    let before = kept.map(|(num, key)| entry(&doc, num, key));
    remove(&mut doc);
    assert!(template_gone(&doc));
    for (num, key) in [(1, b"OpenAction".as_slice()), (11, b"Dest"), (13, b"A"), (14, b"Dest")] {
        assert_eq!(entry(&doc, num, key), None, "object {num} still goes to the template's name");
    }
    assert_eq!(kept.map(|(num, key)| entry(&doc, num, key)), before, "what goes elsewhere by name is left as it is");
}

/// A template page (object 7) whose resources are `resources`, with `part` as object 8, `ten` as
/// object 10 and the catalog naming object 10 under a key of its own.
fn template_part_the_catalog_names(resources: &str, part: Vec<u8>, ten: Vec<u8>) -> Document {
    let page = format!("<< /Type /Page /MediaBox [0 0 300 200] /Contents 9 0 R /Resources << {resources} >> >>");
    let mut doc = with_names(
        b"BT /F1 12 Tf 20 150 Td (Public) Tj ET",
        "<< /Templates << /Names [(t1) 7 0 R] >> >>",
        vec![page.into_bytes(), part, stream("", b"q Q"), ten],
    );
    set_entry(&mut doc, 1, "Custom", "[10 0 R]");
    assert_eq!(crate::sanitize::hidden_templates(&doc).0, 1, "the trees are read whole");
    doc
}

/// Text and pictures a template draws less directly: through a soft mask, an image's masks, a
/// Type 3 glyph, a pattern's shading or a form in a form. When something else keeps one of these
/// (object 10), the removal refuses, as it does for the template's content stream.
#[test]
fn what_a_template_draws_through_something_else_and_the_catalog_keeps_refuses_the_removal() {
    let form = || stream("/Type /XObject /Subtype /Form /BBox [0 0 9 9]", b"BT /F1 12 Tf 1 1 Td (TPLSECRET7731) Tj ET");
    let bits = "/Type /XObject /Subtype /Image /Width 1 /Height 1 /BitsPerComponent 1";
    let mask = || stream(&format!("{bits} /ImageMask true"), b"TPLSECRET7731");
    let grey = || stream(&format!("{bits} /ColorSpace /DeviceGray"), b"TPLSECRET7731");
    let image = |entry: &str| stream(&format!("{bits} /ColorSpace /DeviceGray {entry}"), b"0");
    let glyphs = b"<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1 1] /FontMatrix [1 0 0 1 0 0] /CharProcs << /a 10 0 R >> \
        /Encoding << /Differences [65 /a] >> /FirstChar 65 /LastChar 65 /Widths [1] >>";
    let mesh = stream(
        "/ShadingType 4 /ColorSpace /DeviceGray /BitsPerCoordinate 8 /BitsPerComponent 8 /BitsPerFlag 8 /Decode [0 1 0 1 0 1]",
        b"TPLSECRET7731",
    );
    let tile = stream("/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 9 9] /XStep 9 /YStep 9 /Resources << >>", b"BT (TPLSECRET7731) Tj ET");
    let holds = |resources: &str| stream(&format!("/Type /XObject /Subtype /Form /BBox [0 0 9 9] /Resources << {resources} >>"), b"q Q");
    let null = || b"null".to_vec();
    let cases = [
        ("a soft mask's form", "/ExtGState << /G0 << /SMask << /S /Luminosity /G 10 0 R >> >> >>", null(), form()),
        ("an image's soft mask", "/XObject << /X0 8 0 R >>", image("/SMask 10 0 R"), grey()),
        ("an image's stencil mask", "/XObject << /X0 8 0 R >>", image("/Mask 10 0 R"), mask()),
        ("a Type 3 glyph", "/Font << /T3 8 0 R >>", glyphs.to_vec(), stream("", b"1 0 d0 BT (TPLSECRET7731) Tj ET")),
        ("a pattern's shading", "/Pattern << /P0 << /PatternType 2 /Shading 10 0 R >> >>", null(), mesh),
        ("a form's pattern", "/XObject << /X0 8 0 R >>", holds("/Pattern << /P0 10 0 R >>"), tile),
        ("a form's form", "/XObject << /X0 8 0 R >>", holds("/XObject << /X1 10 0 R >>"), form()),
        ("a form the template lists as a font", "/Font << /F2 10 0 R >>", null(), form()),
    ];
    let mut kept = Vec::new();
    for (what, resources, part, ten) in cases {
        let doc = template_part_the_catalog_names(resources, part, ten);
        for (name, remove) in template_removals() {
            match remove(&mut doc.clone()) {
                Err(RedactError::TemplateKept { .. }) => {}
                other => kept.push(format!("{name}, {what}: {other:?}")),
            }
        }
    }
    assert!(kept.is_empty(), "not refused: {kept:#?}");
}

/// A font file, a `/ToUnicode` map, an ICC profile or a form's metadata holds none of a template's
/// text or pictures: when something else keeps one, the template still leaves the file.
#[test]
fn support_data_of_a_template_the_catalog_keeps_does_not_refuse_the_removal() {
    let font = |entry: &str| format!("<< /Type /Font /Subtype /TrueType /BaseFont /Spare {entry} >>").into_bytes();
    let cases = [
        (
            "a font file",
            "/Font << /F2 8 0 R >>",
            font("/FontDescriptor << /Type /FontDescriptor /FontFile2 10 0 R >>"),
            stream("/Length1 4", b"font"),
        ),
        ("a character map", "/Font << /F2 8 0 R >>", font("/ToUnicode 10 0 R"), stream("", b"cmap")),
        ("a profile", "/ColorSpace << /CS0 [/ICCBased 10 0 R] >>", b"null".to_vec(), stream("/N 3", b"profile")),
        (
            "a form's metadata",
            "/XObject << /X0 8 0 R >>",
            stream("/Type /XObject /Subtype /Form /BBox [0 0 9 9] /Metadata 10 0 R", b"BT (TPLSECRET7731) Tj ET"),
            stream("/Type /Metadata /Subtype /XML", b"<x/>"),
        ),
    ];
    for (what, resources, part, ten) in cases {
        let doc = template_part_the_catalog_names(resources, part, ten);
        for (name, remove) in template_removals() {
            let mut doc = doc.clone();
            remove(&mut doc).unwrap_or_else(|e| panic!("{name}, {what}: {e}"));
            assert!(template_gone(&doc), "{name}, {what}: the template is still in the file");
            assert_eq!(crate::sanitize::hidden_templates(&doc).0, 0, "{name}, {what}: the template is still named");
        }
    }
}

/// The `/Names /Dests` tree is nested deeper than it is read and defines `ZHOME` past the cut, for
/// the visible page; the legacy `/Dests` has a `ZHOME` that opens the template. The template's
/// definition goes, and a link by that string, which the tree still defines, keeps its destination.
#[test]
fn a_link_to_a_name_a_cut_tree_may_still_define_keeps_its_destination() {
    const LEVELS: u32 = 40;
    let mut extra = vec![b"<< /Type /Annot /Subtype /Link /Rect [0 0 9 9] /Dest (ZHOME) >>".to_vec()];
    for n in 11..11 + LEVELS {
        extra.push(format!("<< /Kids [{} 0 R] >>", n + 1).into_bytes());
    }
    extra.push(b"<< /Names [(ZHOME) [3 0 R /Fit]] >>".to_vec());
    let mut doc = tagged_template("/Dests 11 0 R", "/Dests << /ZHOME [7 0 R /Fit] >>", extra);
    set_entry(&mut doc, 3, "Annots", "[10 0 R]");
    remove_hidden(&mut doc, &[Hidden::FormFields]).unwrap();
    assert!(template_gone(&doc));
    let link = doc.get(pdfcraft_cos::ObjRef::new(10, 0));
    assert!(link.as_dict().unwrap().contains(b"Dest"), "the link lost a destination the tree still defines");
}

/// A `/Templates` tree names a visible page beside a hidden one, or only visible ones: Form fields
/// takes out the hidden one, and the visible page keeps its name there, as it does in `/Pages`.
#[test]
fn form_fields_keeps_a_visible_page_named_among_the_templates() {
    let form = "<< /Fields [] >>";
    for (what, names) in [("beside a hidden one", "(shown) 3 0 R (spare) 7 0 R"), ("alone", "(shown) 3 0 R")] {
        let mut doc = with_names(
            b"BT /F1 12 Tf 20 150 Td (Public) Tj ET",
            &format!("<< /Templates << /Names [{names}] >> >> /AcroForm {form}"),
            template_drawing(b"BT /F1 12 Tf 20 150 Td (Spare sheet ZQ-ACCT-5521) Tj ET"),
        );
        remove_hidden(&mut doc, &[Hidden::FormFields]).unwrap();
        let after = saved_named_pages(&doc, b"Templates");
        assert_eq!(after, [(b"shown".to_vec(), true)], "{what}: only the visible page keeps its name");
        assert!(!full_save_holds(&doc, b"ZQ-ACCT-5521"), "{what}: the hidden page's text is still in the file");
    }
}
