//! Hidden information that the removal categories must reach: template pages, the embedded
//! assets of multimedia annotations, and an XFA form's scripts and datasets.

use super::*;
use crate::sanitize::{Hidden, remove_hidden, sanitize, scan_only};

/// The bytes a full save writes for `doc`, with its streams and dictionaries as they are written.
fn saved_bytes(doc: &Document) -> Vec<u8> {
    write_full(doc, &SaveOptions { object_streams: false, ..SaveOptions::default() }).unwrap()
}

/// Whether `text` is in `bytes`.
fn holds(bytes: &[u8], text: &str) -> bool {
    bytes.windows(text.len()).any(|w| w == text.as_bytes())
}

/// An XFA form's scripts and datasets live in its XFA packets. Removing links, actions and
/// JavaScripts takes the packets out, and the scan counts them there, so that category never
/// reports nothing while they stay in the file.
#[test]
fn removing_scripts_takes_the_xfa_packets_and_the_scan_counts_them() {
    let objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R /AcroForm 5 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Annots [6 0 R] >>".to_vec(),
        stream("", b"BT ET"),
        b"<< /Fields [6 0 R] /XFA [(datasets) 7 0 R (template) 8 0 R] >>".to_vec(),
        b"<< /Type /Annot /Subtype /Widget /FT /Tx /T (ssn) /V (FORM-VALUE) /Rect [72 200 272 220] /P 3 0 R >>".to_vec(),
        stream("", b"<xfa:datasets xmlns:xfa=\"http://www.xfa.org/schema/xfa-data/1.0/\"><xfa:data><ssn>DATASET-SECRET</ssn></xfa:data></xfa:datasets>"),
        stream(
            "",
            b"<template xmlns=\"http://www.xfa.org/schema/xfa-template/3.3/\"><subform name=\"form1\"><field name=\"ssn\"><event activity=\"initialize\"><script>SCRIPT-SECRET</script></event></field></subform></template>",
        ),
    ];
    let mut doc = pdf(objs);
    assert_eq!(scan_only(&doc, &[Hidden::LinksActionsScripts]), [(Hidden::LinksActionsScripts, 1)], "the XFA packets are counted");
    remove_hidden(&mut doc, &[Hidden::LinksActionsScripts]).unwrap();
    let bytes = saved_bytes(&doc);
    assert!(!holds(&bytes, "DATASET-SECRET"), "the XFA datasets survived");
    assert!(!holds(&bytes, "SCRIPT-SECRET"), "the XFA script survived");
    let saved = Document::open(Arc::new(bytes)).unwrap();
    let cat = saved.get(saved.root().unwrap()).as_dict().cloned().unwrap();
    let acro = cat.get(b"AcroForm").map(|a| saved.resolve(a).as_dict().cloned().unwrap_or_default()).unwrap_or_default();
    assert!(acro.get(b"XFA").is_none(), "/XFA is gone from the saved AcroForm");
}

/// A movie's file and a 3D model are embedded data of multimedia annotations. Attachments counts
/// them and removes them, whether the annotation is an object of its own or written in its page's
/// list, and the saved file keeps neither.
#[test]
fn multimedia_embedded_data_is_an_attachment() {
    let objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Annots [5 0 R << /Type /Annot /Subtype /3D /Rect [60 0 110 50] /3DD 8 0 R >>] >>".to_vec(),
        stream("", b"BT ET"),
        b"<< /Type /Annot /Subtype /Movie /Rect [0 0 50 50] /Movie << /F 6 0 R >> >>".to_vec(),
        b"<< /Type /Filespec /F (clip.mp4) /EF << /F 7 0 R >> >>".to_vec(),
        stream("", b"MOVIE-SECRET"),
        stream("", b"MODEL-SECRET"),
    ];
    let mut doc = pdf(objs);
    assert_eq!(scan_only(&doc, &[Hidden::Attachments]), [(Hidden::Attachments, 2)], "the movie's file and the 3D model count");
    remove_hidden(&mut doc, &[Hidden::Attachments]).unwrap();
    let bytes = saved_bytes(&doc);
    assert!(!holds(&bytes, "MOVIE-SECRET"), "the movie's embedded file survived");
    assert!(!holds(&bytes, "MODEL-SECRET"), "the 3D model survived");
}

/// A document of one visible page and one hidden template page (`/Names /Templates`) whose content
/// is `TEMPLATE-SECRET`, with `catalog` as its catalog.
fn template_fixture(catalog: &[u8]) -> Document {
    let objs: Vec<Vec<u8>> = vec![
        catalog.to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R >>".to_vec(),
        stream("", b"BT ET"),
        b"<< /Type /Page /MediaBox [0 0 300 300] /Contents 6 0 R >>".to_vec(),
        stream("", b"BT /F1 10 Tf 10 100 Td (TEMPLATE-SECRET) Tj ET"),
    ];
    pdf(objs)
}

/// A hidden template page (`/Names /Templates`) is not one of the document's pages, but it still
/// holds its content: full removal (Sanitize Document) takes it out of the saved file.
#[test]
fn a_hidden_template_page_goes_with_sanitize() {
    let mut doc = template_fixture(b"<< /Type /Catalog /Pages 2 0 R /Names << /Templates << /Names [(t) 5 0 R] >> >> >>");
    assert!(saved_bytes(&doc).windows(15).any(|w| w == b"TEMPLATE-SECRET"), "the template page is in the file before");
    sanitize(&mut doc).unwrap();
    let bytes = saved_bytes(&doc);
    assert!(!bytes.windows(15).any(|w| w == b"TEMPLATE-SECRET"), "the hidden template page survived sanitize");
    Document::open(Arc::new(bytes)).expect("the sanitized file reads back");
}

/// Template pages are form machinery, so they belong to Form fields: removing scripts alone leaves
/// them, as it leaves the form's fields.
#[test]
fn removing_scripts_keeps_the_template_pages() {
    let mut doc = template_fixture(
        b"<< /Type /Catalog /Pages 2 0 R /OpenAction << /S /Named /N /NextPage >> /Names << /Templates << /Names [(t) 5 0 R] >> >> >>",
    );
    remove_hidden(&mut doc, &[Hidden::LinksActionsScripts]).unwrap();
    assert!(saved_bytes(&doc).windows(15).any(|w| w == b"TEMPLATE-SECRET"), "scripts-only removal took the template page");
}

/// Form fields removal takes the template pages, and the scan counts them under Form fields, so a
/// category-by-category removal reports them. An AcroForm with no fields counts its own item too.
#[test]
fn form_fields_removal_takes_the_template_pages_and_the_scan_counts_them() {
    let mut doc = template_fixture(b"<< /Type /Catalog /Pages 2 0 R /Names << /Templates << /Names [(t) 5 0 R] >> >> >>");
    assert_eq!(scan_only(&doc, &[Hidden::FormFields]), [(Hidden::FormFields, 1)], "the template page is counted");
    let done = remove_hidden(&mut doc, &[Hidden::FormFields]).unwrap();
    assert_eq!(done, [(Hidden::FormFields, 1)]);
    assert!(!saved_bytes(&doc).windows(15).any(|w| w == b"TEMPLATE-SECRET"), "form fields removal left the template page");

    let mut doc = template_fixture(b"<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [] >> /Names << /Templates << /Names [(t) 5 0 R] >> >> >>");
    assert_eq!(scan_only(&doc, &[Hidden::FormFields]), [(Hidden::FormFields, 2)], "the AcroForm and the template page are counted");
    remove_hidden(&mut doc, &[Hidden::FormFields]).unwrap();
    let bytes = saved_bytes(&doc);
    assert!(!bytes.windows(15).any(|w| w == b"TEMPLATE-SECRET"), "form fields removal left the template page");
    let saved = Document::open(Arc::new(bytes)).unwrap();
    assert!(saved.get(saved.root().unwrap()).as_dict().is_some_and(|c| c.get(b"AcroForm").is_none()), "the AcroForm is gone");
}

/// A multimedia annotation's `/Subtype` may be an indirect reference (ISO 32000-2 §7.3.10). It is
/// classed as the annotation it names, in the scan and in removal alike: a 3D model written in a
/// page's list and a movie written as an object are both found and their embedded data removed.
#[test]
fn multimedia_with_an_indirect_subtype_is_found_and_stripped() {
    let objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Annots [5 0 R << /Type /Annot /Subtype 6 0 R /Rect [60 0 110 50] /3DD 8 0 R >>] >>".to_vec(),
        stream("", b"BT ET"),
        b"<< /Type /Annot /Subtype 7 0 R /Rect [0 0 50 50] /Movie << /F 9 0 R >> >>".to_vec(),
        b"/3D".to_vec(),
        b"/Movie".to_vec(),
        stream("", b"MODEL-SECRET"),
        b"<< /Type /Filespec /F (clip.mp4) /EF << /F 10 0 R >> >>".to_vec(),
        stream("", b"MOVIE-SECRET"),
    ];
    let mut doc = pdf(objs);
    assert_eq!(scan_only(&doc, &[Hidden::Attachments]), [(Hidden::Attachments, 2)], "the movie's file and the 3D model count");
    remove_hidden(&mut doc, &[Hidden::Attachments]).unwrap();
    let bytes = saved_bytes(&doc);
    assert!(!holds(&bytes, "MOVIE-SECRET"), "the movie's embedded file survived");
    assert!(!holds(&bytes, "MODEL-SECRET"), "the 3D model survived");
    let saved = Document::open(Arc::new(bytes)).unwrap();
    assert_eq!(annots_of(&saved, &pdfcraft_model::pages(&saved)[0].dict).len(), 2, "both annotations stay");
}

/// An annotation's `/P` names its page, whose `/Annots` list holds the annotations written in
/// place. Following it would count those again, so the count stays at what the document holds.
#[test]
fn multimedia_counts_do_not_follow_the_page_back_reference() {
    let objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Annots [5 0 R << /Type /Annot /Subtype /3D /Rect [60 0 110 50] /3DD 8 0 R /P 3 0 R >>] >>".to_vec(),
        stream("", b"BT ET"),
        b"<< /Type /Annot /Subtype /Movie /Rect [0 0 50 50] /Movie << /F 6 0 R >> /P 3 0 R >>".to_vec(),
        b"<< /Type /Filespec /F (clip.mp4) /EF << /F 7 0 R >> >>".to_vec(),
        stream("", b"MOVIE-SECRET"),
        stream("", b"MODEL-SECRET"),
    ];
    let mut doc = pdf(objs);
    assert_eq!(scan_only(&doc, &[Hidden::Attachments]), [(Hidden::Attachments, 2)], "the movie's file and the 3D model are each counted once");
    remove_hidden(&mut doc, &[Hidden::Attachments]).unwrap();
    let bytes = saved_bytes(&doc);
    assert!(!holds(&bytes, "MOVIE-SECRET") && !holds(&bytes, "MODEL-SECRET"), "embedded data survived");
}

/// A template tree nested deeper than the walk follows still counts its pages: the scan reports
/// them, so the form fields category is offered rather than shown as having nothing. A tree with
/// no entries at all counts nothing.
#[test]
fn a_template_tree_nested_too_deep_is_still_counted() {
    let mut objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R /Names << /Templates 5 0 R >> >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R >>".to_vec(),
        stream("", b"BT ET"),
    ];
    // 5–43: a chain of name tree nodes, each the only kid of the one before it; 44 holds the
    // template page (45), whose content is 46.
    for n in 5..=43 {
        objs.push(format!("<< /Kids [{} 0 R] >>", n + 1).into_bytes());
    }
    objs.push(b"<< /Names [(t) 45 0 R] >>".to_vec());
    objs.push(b"<< /Type /Page /MediaBox [0 0 300 300] /Contents 46 0 R >>".to_vec());
    objs.push(stream("", b"BT /F1 10 Tf 10 100 Td (TEMPLATE-SECRET) Tj ET"));
    let doc = pdf(objs);
    let counted: usize = scan_only(&doc, &[Hidden::FormFields]).iter().map(|c| c.1).sum();
    assert!(counted > 0, "a template tree past the walk's depth was counted as empty");

    let empty = template_fixture(b"<< /Type /Catalog /Pages 2 0 R /Names << /Templates << /Names [] >> >> >>");
    let counted: usize = scan_only(&empty, &[Hidden::FormFields]).iter().map(|c| c.1).sum();
    assert_eq!(counted, 0, "an empty template tree counts nothing");
}

/// A template page that a named destination still names is not removed with the template tree,
/// so its content would stay in the saved file. Form fields removal takes its content out, while
/// a visible page is left as it was.
#[test]
fn a_template_page_named_by_a_destination_loses_its_content() {
    let mut doc =
        template_fixture(b"<< /Type /Catalog /Pages 2 0 R /Names << /Templates << /Names [(t) 5 0 R] >> >> /Dests << /Hidden [5 0 R /Fit] >> >>");
    remove_hidden(&mut doc, &[Hidden::FormFields]).unwrap();
    let bytes = saved_bytes(&doc);
    assert!(!holds(&bytes, "TEMPLATE-SECRET"), "the template page's content survived");
    let saved = Document::open(Arc::new(bytes)).unwrap();
    let pages = pdfcraft_model::pages(&saved);
    assert_eq!(pages.len(), 1, "the visible page tree is unchanged");
    assert!(pages[0].dict.contains(b"Contents"), "the visible page lost its content");
}

/// A document whose template tree is `nodes` nodes deep: each node is the only kid of the one
/// before it, and the last names the template page, whose content is `TEMPLATE-SECRET`.
fn template_chain(nodes: usize) -> Document {
    let page = 5 + nodes;
    let mut objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R /Names << /Templates 5 0 R >> >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R >>".to_vec(),
        stream("", b"BT ET"),
    ];
    for n in 0..nodes {
        objs.push(if n + 1 < nodes { format!("<< /Kids [{} 0 R] >>", n + 6) } else { format!("<< /Names [(t) {page} 0 R] >>") }.into_bytes());
    }
    objs.push(format!("<< /Type /Page /MediaBox [0 0 300 300] /Contents {} 0 R >>", page + 1).into_bytes());
    objs.push(stream("", b"BT /F1 10 Tf 10 100 Td (TEMPLATE-SECRET) Tj ET"));
    pdf(objs)
}

/// A template tree within the walk's depth is read in full: its page is blanked, and the saved file,
/// read back, keeps none of its content.
#[test]
fn a_deep_template_tree_within_the_limit_is_removed_with_its_page() {
    let mut doc = template_chain(33);
    sanitize(&mut doc).unwrap();
    let bytes = saved_bytes(&doc);
    assert!(!holds(&bytes, "TEMPLATE-SECRET"), "the deep template page survived");
    let saved = Document::open(Arc::new(bytes)).unwrap();
    assert_eq!(pdfcraft_model::pages(&saved).len(), 1, "the visible page tree is unchanged");
}

/// A template tree nested past the walk's depth can't be read in full, so removal is refused: the
/// document is left as it was, and no removal is reported for the pages it didn't reach.
#[test]
fn a_template_tree_past_the_depth_limit_refuses_removal_and_changes_nothing() {
    let mut doc = template_chain(40);
    assert!(sanitize(&mut doc).is_err(), "a tree past the depth limit was removed");
    assert!(holds(&saved_bytes(&doc), "TEMPLATE-SECRET"), "a refused removal changed the document");
    assert!(remove_hidden(&mut doc, &[Hidden::FormFields]).is_err());
}

/// A template tree of more entries than one walk may read is refused, with the document unchanged.
#[test]
fn a_template_tree_past_the_walk_budget_refuses_removal() {
    let refs = vec!["5 0 R"; 1_000_001].join(" ");
    let mut doc = template_fixture(format!("<< /Type /Catalog /Pages 2 0 R /Names << /Templates << /Kids [{refs}] >> >> >>").as_bytes());
    assert!(remove_hidden(&mut doc, &[Hidden::FormFields]).is_err());
    assert!(holds(&saved_bytes(&doc), "TEMPLATE-SECRET"), "a refused removal changed the document");
}

/// A template tree that isn't well formed (a kid that is a number) is refused rather than read as
/// empty.
#[test]
fn a_malformed_template_node_refuses_removal() {
    // The `/Kids [42]` node names no page, so the template page is kept reachable by a destination
    // that removal doesn't take. Otherwise the page would be absent from every saved file, and the
    // check below could not see a change.
    let mut doc = template_fixture(b"<< /Type /Catalog /Pages 2 0 R /Names << /Templates << /Kids [42] >> >> /Dests << /Hidden [5 0 R /Fit] >> >>");
    assert!(holds(&saved_bytes(&doc), "TEMPLATE-SECRET"), "the fixture's template page is not in the saved file");
    assert!(remove_hidden(&mut doc, &[Hidden::FormFields]).is_err());
    assert!(holds(&saved_bytes(&doc), "TEMPLATE-SECRET"), "a refused removal changed the document");
}

/// A template node written in place in its parent's `/Kids` is read like an indirect one: the page it
/// names is blanked, even though a destination still names it.
#[test]
fn a_template_node_written_in_place_has_its_page_blanked() {
    let mut doc = template_fixture(
        b"<< /Type /Catalog /Pages 2 0 R /Names << /Templates << /Kids [<< /Names [(t) 5 0 R] >>] >> >> /Dests << /Hidden [5 0 R /Fit] >> >>",
    );
    remove_hidden(&mut doc, &[Hidden::FormFields]).unwrap();
    let bytes = saved_bytes(&doc);
    assert!(!holds(&bytes, "TEMPLATE-SECRET"), "the template page written in place survived");
    let saved = Document::open(Arc::new(bytes)).unwrap();
    assert_eq!(pdfcraft_model::pages(&saved).len(), 1, "the visible page tree is unchanged");
}

/// A template entry written in place is a page held by its node, which goes with the tree: the
/// content it held is gone from the saved file, and the visible page keeps its content.
#[test]
fn an_inline_template_entry_goes_with_its_tree() {
    let mut doc = template_fixture(
        b"<< /Type /Catalog /Pages 2 0 R /Names << /Templates << /Names [(t) << /Type /Page /MediaBox [0 0 300 300] /Contents 6 0 R >>] >> >> >>",
    );
    sanitize(&mut doc).unwrap();
    let bytes = saved_bytes(&doc);
    assert!(!holds(&bytes, "TEMPLATE-SECRET"), "the inline template page survived");
    let saved = Document::open(Arc::new(bytes)).unwrap();
    let pages = pdfcraft_model::pages(&saved);
    assert_eq!(pages.len(), 1, "the visible page tree is unchanged");
    assert!(pages[0].dict.contains(b"Contents"), "the visible page lost its content");
}

/// A template entry that names an object which is not a page (here, the font the visible page draws
/// with) refuses removal: blanking it would break the visible text, so the document is left as it was.
#[test]
fn a_template_entry_naming_a_shared_non_page_refuses_removal() {
    let objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R /Names << /Templates << /Names [(t) 6 0 R] >> >> >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources << /Font << /F1 6 0 R >> >> >>".to_vec(),
        stream("", b"BT /F1 10 Tf 10 100 Td (VISIBLE-TEXT) Tj ET"),
        b"<< >>".to_vec(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(),
    ];
    let mut doc = pdf(objs);
    assert!(remove_hidden(&mut doc, &[Hidden::FormFields]).is_err(), "a non-page entry was blanked");
    assert!(holds(&saved_bytes(&doc), "VISIBLE-TEXT"), "the visible text was lost");
}

/// A template entry that names a visible page is left as the visible page tree has it: removal keeps
/// the page and its content.
#[test]
fn a_template_entry_naming_a_visible_page_keeps_it() {
    let mut doc = template_fixture(b"<< /Type /Catalog /Pages 2 0 R /Names << /Templates << /Names [(t) 3 0 R] >> >> >>");
    sanitize(&mut doc).unwrap();
    let saved = Document::open(Arc::new(saved_bytes(&doc))).unwrap();
    let pages = pdfcraft_model::pages(&saved);
    assert_eq!(pages.len(), 1, "the visible page is gone");
    assert!(pages[0].dict.contains(b"Contents"), "the visible page lost its content");
}

/// A rendition that a screen annotation's action names, and that `/Names /Renditions` names too, keeps
/// its clip's file once the action is taken out. Full Sanitize strips the embedded data before it
/// removes the action, so neither the stream nor its payload survives; attachments-only removal does
/// the same.
#[test]
fn a_rendition_shared_with_a_screen_action_loses_its_payload() {
    let objs = || -> Vec<Vec<u8>> {
        vec![
            b"<< /Type /Catalog /Pages 2 0 R /Names << /Renditions << /Names [(r) 7 0 R] >> >> >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Annots [5 0 R] >>".to_vec(),
            stream("", b"BT ET"),
            b"<< /Type /Annot /Subtype /Screen /Rect [0 0 50 50] /A 6 0 R >>".to_vec(),
            b"<< /S /Rendition /R 7 0 R >>".to_vec(),
            b"<< /Type /Rendition /S /MR /C 8 0 R >>".to_vec(),
            b"<< /Type /MediaClip /S /MCD /D 9 0 R >>".to_vec(),
            b"<< /Type /Filespec /F (clip.mp4) /EF << /F 10 0 R >> >>".to_vec(),
            stream("", b"RENDITION-PAYLOAD"),
        ]
    };
    let mut doc = pdf(objs());
    sanitize(&mut doc).unwrap();
    let bytes = saved_bytes(&doc);
    assert!(!holds(&bytes, "RENDITION-PAYLOAD"), "the rendition's payload survived full sanitize");
    Document::open(Arc::new(bytes)).expect("the sanitized file reads back");

    let mut doc = pdf(objs());
    remove_hidden(&mut doc, &[Hidden::Attachments]).unwrap();
    assert!(!holds(&saved_bytes(&doc), "RENDITION-PAYLOAD"), "attachments-only removal left the payload");
}

/// Rich media embedded data (a file named in an asset list) is an attachment: removing attachments
/// takes its payload out of the saved file, and the annotation stays.
#[test]
fn a_rich_media_asset_is_an_attachment() {
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Annots [5 0 R] >>".to_vec(),
        stream("", b"BT ET"),
        b"<< /Type /Annot /Subtype /RichMedia /Rect [0 0 50 50] /RichMediaContent << /Assets << /Names [(clip.mp4) 6 0 R] >> >> >>".to_vec(),
        b"<< /Type /Filespec /F (clip.mp4) /EF << /F 7 0 R >> >>".to_vec(),
        stream("", b"RICHMEDIA-PAYLOAD"),
    ]);
    remove_hidden(&mut doc, &[Hidden::Attachments]).unwrap();
    let bytes = saved_bytes(&doc);
    assert!(!holds(&bytes, "RICHMEDIA-PAYLOAD"), "the rich media asset survived");
    let saved = Document::open(Arc::new(bytes)).unwrap();
    assert_eq!(annots_of(&saved, &pdfcraft_model::pages(&saved)[0].dict).len(), 1, "the annotation stays");
}

/// A catalog whose `/Names` or `/Templates` entry is present but isn't a dictionary holds a template
/// tree that can't be read. The scan counts it as a template page, and removal is refused with the
/// document as it was: read as empty, the form's pages would go unchecked.
#[test]
fn a_malformed_templates_entry_refuses_removal_and_is_counted() {
    // `/Shared` keeps the template page reachable from the trailer: a full save writes only what the
    // trailer reaches, so without it the page would be missing from the saved bytes before any removal.
    let catalogs: [&[u8]; 3] = [
        b"<< /Type /Catalog /Pages 2 0 R /Names 42 /Shared 5 0 R >>",
        b"<< /Type /Catalog /Pages 2 0 R /Names << /Templates 42 >> /Shared 5 0 R >>",
        b"<< /Type /Catalog /Pages 2 0 R /Names << /Templates [5 0 R] >> >>",
    ];
    for catalog in catalogs {
        let mut doc = template_fixture(catalog);
        assert_eq!(scan_only(&doc, &[Hidden::FormFields]), [(Hidden::FormFields, 1)], "{}", String::from_utf8_lossy(catalog));
        assert!(remove_hidden(&mut doc, &[Hidden::FormFields]).is_err(), "{}", String::from_utf8_lossy(catalog));
        assert!(holds(&saved_bytes(&doc), "TEMPLATE-SECRET"), "a refused removal changed the document");
    }
}

/// A template entry written in place is a page, or it is refused: a number, a null, or a dictionary
/// that is no page names nothing the removal can account for, so it is never passed over.
#[test]
fn an_inline_template_entry_that_is_not_a_page_refuses_removal() {
    for entry in ["42", "null", "<< /Type /Font >>"] {
        // `/Shared` keeps the template page reachable from the trailer, so the saved bytes hold its content
        // before any removal (see `a_malformed_templates_entry_refuses_removal_and_is_counted`).
        let catalog = format!("<< /Type /Catalog /Pages 2 0 R /Names << /Templates << /Names [(t) {entry}] >> >> /Shared 5 0 R >>");
        let mut doc = template_fixture(catalog.as_bytes());
        assert!(remove_hidden(&mut doc, &[Hidden::FormFields]).is_err(), "{entry} was passed over");
        assert!(holds(&saved_bytes(&doc), "TEMPLATE-SECRET"), "a refused removal changed the document");
    }
}

/// A visible page listed through a chain of references (an indirect object that is only a reference)
/// is the page the chain ends at. A template entry naming that page directly, or through a chain of
/// its own, names the visible page, so removal keeps it and its content.
#[test]
fn a_template_entry_naming_a_visible_page_through_a_chain_keeps_it() {
    let chained_page = |kids: &str, entry: &str| {
        pdf(vec![
            format!("<< /Type /Catalog /Pages 2 0 R /Names << /Templates << /Names [(t) {entry}] >> >> >>").into_bytes(),
            format!("<< /Type /Pages /Kids [{kids}] /Count 1 >>").into_bytes(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R >>".to_vec(),
            stream("", b"BT /F1 10 Tf 10 100 Td (VISIBLE-TEXT) Tj ET"),
            b"3 0 R".to_vec(),
        ])
    };
    for (kids, entry) in [("5 0 R", "3 0 R"), ("3 0 R", "5 0 R")] {
        let mut doc = chained_page(kids, entry);
        remove_hidden(&mut doc, &[Hidden::FormFields]).unwrap_or_else(|e| panic!("kids {kids}, entry {entry}: {e:?}"));
        let bytes = saved_bytes(&doc);
        assert!(holds(&bytes, "VISIBLE-TEXT"), "kids {kids}, entry {entry}: the visible page lost its content");
        let saved = Document::open(Arc::new(bytes)).unwrap();
        assert_eq!(listed_pages(&saved), 1, "kids {kids}, entry {entry}: the visible page tree changed");
    }
}

/// The pages the page tree root of a saved file lists, counting each kid that is a page once its
/// reference chain is followed. `pdfcraft_model::pages` reads each kid as it is written, so it misses a
/// kid that is a reference to a reference (which a save keeps); this count doesn't depend on that.
fn listed_pages(doc: &Document) -> usize {
    let catalog = doc.get(doc.root().expect("the file has a catalog"));
    let page_tree = catalog.as_dict().and_then(|c| c.get(b"Pages").cloned()).expect("the catalog has a page tree");
    let root = doc.resolve(&page_tree);
    let kids = root.as_dict().and_then(|p| p.get(b"Kids").cloned()).expect("the page tree root has kids");
    let kids = doc.resolve(&kids);
    kids.as_array()
        .expect("the kids are an array")
        .iter()
        .filter(|kid| doc.resolve(kid).as_dict().is_some_and(|d| d.name(b"Type") == Some(b"Page")))
        .count()
}

/// The app writes a hidden template page as `/Type /Template`, not `/Type /Page`. Form fields removal
/// and Sanitize take it out like a `/Type /Page` template page, and the saved file reads back.
#[test]
fn an_app_written_template_page_is_removed() {
    let objs = || -> Vec<Vec<u8>> {
        vec![
            b"<< /Type /Catalog /Pages 2 0 R /Names << /Templates << /Names [(t) 5 0 R] >> >> >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R >>".to_vec(),
            stream("", b"BT ET"),
            b"<< /Type /Template /MediaBox [0 0 300 300] /Contents 6 0 R >>".to_vec(),
            stream("", b"BT /F1 10 Tf 10 100 Td (TEMPLATE-SECRET) Tj ET"),
        ]
    };
    let mut doc = pdf(objs());
    assert_eq!(scan_only(&doc, &[Hidden::FormFields]), [(Hidden::FormFields, 1)], "the template page is counted");
    remove_hidden(&mut doc, &[Hidden::FormFields]).expect("form fields removal refused an app-written template page");
    let bytes = saved_bytes(&doc);
    assert!(!holds(&bytes, "TEMPLATE-SECRET"), "the app-written template page survived form fields removal");
    assert_eq!(pdfcraft_model::pages(&Document::open(Arc::new(bytes)).unwrap()).len(), 1, "the visible page tree changed");

    let mut doc = pdf(objs());
    sanitize(&mut doc).expect("sanitize refused an app-written template page");
    let bytes = saved_bytes(&doc);
    assert!(!holds(&bytes, "TEMPLATE-SECRET"), "the app-written template page survived sanitize");
    Document::open(Arc::new(bytes)).expect("the sanitized file reads back");
}

/// A visible page is a leaf even with a `/Kids` entry, as the page model reads it. A template entry
/// that names it keeps it visible, so removal keeps its content.
#[test]
fn a_visible_page_with_kids_named_by_a_template_entry_keeps_its_content() {
    let objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R /Names << /Templates << /Names [(t) 3 0 R] >> >> >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Kids [] >>".to_vec(),
        stream("", b"BT /F1 10 Tf 10 100 Td (VISIBLE-TEXT) Tj ET"),
    ];
    let mut doc = pdf(objs);
    remove_hidden(&mut doc, &[Hidden::FormFields]).unwrap();
    let bytes = saved_bytes(&doc);
    assert!(holds(&bytes, "VISIBLE-TEXT"), "the visible page named by a template entry lost its content");
    assert_eq!(pdfcraft_model::pages(&Document::open(Arc::new(bytes)).unwrap()).len(), 1, "the visible page tree changed");
}

/// An indirect template node that another part of the catalog also names holds its template page
/// written in place. Removing the tree would drop only the reference to that node, so the page would
/// stay in the file for the other reference to reach. Removal refuses before anything changes, under
/// Sanitize and under Form fields alike.
#[test]
fn an_inline_template_page_in_a_shared_node_refuses_removal() {
    let objs = || -> Vec<Vec<u8>> {
        vec![
            b"<< /Type /Catalog /Pages 2 0 R /Names << /Templates 5 0 R >> /Shared [5 0 R] >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R >>".to_vec(),
            stream("", b"BT ET"),
            b"<< /Names [(t) << /Type /Page /MediaBox [0 0 300 300] /Contents 6 0 R >>] >>".to_vec(),
            stream("", b"BT /F1 10 Tf 10 100 Td (TEMPLATE-SECRET) Tj ET"),
        ]
    };
    let mut doc = pdf(objs());
    assert!(sanitize(&mut doc).is_err(), "sanitize removed a template page the file shares");
    assert!(remove_hidden(&mut doc, &[Hidden::FormFields]).is_err(), "form fields removal removed a shared template page");
    let bytes = saved_bytes(&doc);
    assert!(holds(&bytes, "TEMPLATE-SECRET"), "a refused removal changed the document");
    Document::open(Arc::new(bytes)).expect("the document still reads back");
}

/// A document of one visible page whose catalog is `catalog`.
fn plain_catalog(catalog: &[u8]) -> Document {
    pdf(vec![
        catalog.to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R >>".to_vec(),
        stream("", b"BT ET"),
    ])
}

/// A `/Names`, `/EmbeddedFiles` or `/JavaScript` entry that is present but malformed is unknown: the scan
/// counts it under the category its tree feeds, never as absent. A well-formed empty tree counts nothing.
#[test]
fn a_malformed_name_tree_carrier_is_counted_not_absent() {
    let rows: [(&[u8], Hidden); 5] = [
        (b"<< /Type /Catalog /Pages 2 0 R /Names 42 >>", Hidden::Attachments),
        (b"<< /Type /Catalog /Pages 2 0 R /Names 42 >>", Hidden::LinksActionsScripts),
        (b"<< /Type /Catalog /Pages 2 0 R /Names << /EmbeddedFiles 42 >> >>", Hidden::Attachments),
        (b"<< /Type /Catalog /Pages 2 0 R /Names << /EmbeddedFiles << /Kids [42] >> >> >>", Hidden::Attachments),
        (b"<< /Type /Catalog /Pages 2 0 R /Names << /JavaScript 42 >> >>", Hidden::LinksActionsScripts),
    ];
    for (catalog, h) in rows {
        let doc = plain_catalog(catalog);
        assert_eq!(scan_only(&doc, &[h]), [(h, 1)], "{h:?} for {}", String::from_utf8_lossy(catalog));
    }
    let empty = plain_catalog(b"<< /Type /Catalog /Pages 2 0 R /Names << /EmbeddedFiles << /Names [] >> >> >>");
    assert_eq!(scan_only(&empty, &[Hidden::Attachments]), [(Hidden::Attachments, 0)], "an empty tree counts nothing");
}

/// A catalog `/Names` that isn't a dictionary may hold the embedded files and scripts, which can't be
/// taken apart: removing attachments or scripts is refused, with the document as it was.
#[test]
fn a_malformed_catalog_names_refuses_attachment_and_script_removal() {
    let mut doc = plain_catalog(b"<< /Type /Catalog /Pages 2 0 R /Names 42 >>");
    assert!(remove_hidden(&mut doc, &[Hidden::Attachments]).is_err());
    assert!(remove_hidden(&mut doc, &[Hidden::LinksActionsScripts]).is_err());
    assert!(sanitize(&mut doc).is_err());
    Document::open(Arc::new(saved_bytes(&doc))).expect("the document still reads back");
}

/// A file specification's related files (`/RF`) are embedded data: removing attachments takes their
/// streams out of the saved file. The specification itself stays, since an outline's action names it.
#[test]
fn a_related_file_of_a_specification_is_removed_with_attachments() {
    let objs = || -> Vec<Vec<u8>> {
        vec![
            b"<< /Type /Catalog /Pages 2 0 R /Outlines 5 0 R >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R >>".to_vec(),
            stream("", b"BT ET"),
            b"<< /Type /Outlines /First 6 0 R /Last 6 0 R /Count 1 >>".to_vec(),
            b"<< /Title (Launch) /Parent 5 0 R /A << /S /Launch /F 7 0 R >> >>".to_vec(),
            b"<< /Type /Filespec /F (main.txt) /RF << /F [(related.txt) 8 0 R] >> >>".to_vec(),
            stream("", b"RELATED-SECRET"),
        ]
    };
    let mut doc = pdf(objs());
    assert_eq!(scan_only(&doc, &[Hidden::Attachments]), [(Hidden::Attachments, 1)], "the related file is counted");
    remove_hidden(&mut doc, &[Hidden::Attachments]).unwrap();
    let bytes = saved_bytes(&doc);
    assert!(!holds(&bytes, "RELATED-SECRET"), "the related file survived attachments removal");
    assert!(holds(&bytes, "main.txt"), "the specification the action names was removed too");
    Document::open(Arc::new(bytes)).expect("the saved file reads back");
}

/// Each related-file pair is a name then its stream: two well-formed pairs are both removed with attachments.
#[test]
fn every_related_file_pair_is_removed_with_attachments() {
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R /Outlines 5 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R >>".to_vec(),
        stream("", b"BT ET"),
        b"<< /Type /Outlines /First 6 0 R /Last 6 0 R /Count 1 >>".to_vec(),
        b"<< /Title (Launch) /Parent 5 0 R /A << /S /Launch /F 7 0 R >> >>".to_vec(),
        b"<< /Type /Filespec /F (main.txt) /RF << /F [(first.txt) 8 0 R (second.txt) 9 0 R] >> >>".to_vec(),
        stream("", b"FIRST-SECRET"),
        stream("", b"SECOND-SECRET"),
    ]);
    assert_eq!(scan_only(&doc, &[Hidden::Attachments]), [(Hidden::Attachments, 1)], "the related files are counted");
    remove_hidden(&mut doc, &[Hidden::Attachments]).unwrap();
    let bytes = saved_bytes(&doc);
    assert!(!holds(&bytes, "FIRST-SECRET"), "the first related file survived attachments removal");
    assert!(!holds(&bytes, "SECOND-SECRET"), "the second related file survived attachments removal");
    Document::open(Arc::new(bytes)).expect("the saved file reads back");
}

/// A related file's stream that something else also names (here a catalog key, or an array in one) is not
/// the specification's alone: removing the `/RF` key would leave the stream in the saved file. Attachments
/// removal refuses with the document as it was, and so does Sanitize.
#[test]
fn a_related_file_stream_named_elsewhere_refuses_removal() {
    for keep in ["/Keep 8 0 R", "/Keep [8 0 R]"] {
        let mut doc = pdf(vec![
            format!("<< /Type /Catalog /Pages 2 0 R /Outlines 5 0 R {keep} >>").into_bytes(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R >>".to_vec(),
            stream("", b"BT ET"),
            b"<< /Type /Outlines /First 6 0 R /Last 6 0 R /Count 1 >>".to_vec(),
            b"<< /Title (Launch) /Parent 5 0 R /A << /S /Launch /F 7 0 R >> >>".to_vec(),
            b"<< /Type /Filespec /F (main.txt) /RF << /F [(related.txt) 8 0 R] >> >>".to_vec(),
            stream("", b"RELATED-SECRET"),
        ]);
        let before = saved_bytes(&doc);
        assert!(remove_hidden(&mut doc, &[Hidden::Attachments]).is_err(), "{keep}: a related file was removed while something else names it");
        assert_eq!(saved_bytes(&doc), before, "{keep}: a refused removal changed the document");
        assert!(sanitize(&mut doc).is_err(), "{keep}: sanitize removed a related file that something else names");
        assert_eq!(saved_bytes(&doc), before, "{keep}: a refused sanitize changed the document");
        Document::open(Arc::new(before)).expect("the document still reads back");
    }
}

/// A document of one visible page whose catalog is `catalog`, with object 5 a null object: a carrier
/// that is present and resolves to null.
fn plain_catalog_with_null(catalog: &[u8]) -> Document {
    pdf(vec![
        catalog.to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R >>".to_vec(),
        stream("", b"BT ET"),
        b"null".to_vec(),
    ])
}

/// A `/Names`, `/EmbeddedFiles` or `/JavaScript` entry that is present and resolves to null (an indirect
/// null object) is unknown, as a malformed one is: the scan counts it under its category, and removal is
/// refused with the document as it was, so the tree it stood for is never taken apart unseen.
#[test]
fn a_null_name_tree_carrier_is_unknown_and_refuses_removal() {
    let rows: [(&[u8], Hidden); 4] = [
        (b"<< /Type /Catalog /Pages 2 0 R /Names 5 0 R >>", Hidden::Attachments),
        (b"<< /Type /Catalog /Pages 2 0 R /Names 5 0 R >>", Hidden::LinksActionsScripts),
        (b"<< /Type /Catalog /Pages 2 0 R /Names << /EmbeddedFiles 5 0 R >> >>", Hidden::Attachments),
        (b"<< /Type /Catalog /Pages 2 0 R /Names << /JavaScript 5 0 R >> >>", Hidden::LinksActionsScripts),
    ];
    for (catalog, h) in rows {
        let what = String::from_utf8_lossy(catalog).into_owned();
        let mut doc = plain_catalog_with_null(catalog);
        assert_eq!(scan_only(&doc, &[h]), [(h, 1)], "{h:?} for {what}");
        let before = saved_bytes(&doc);
        assert!(remove_hidden(&mut doc, &[h]).is_err(), "{h:?} was removed through a null carrier: {what}");
        assert_eq!(saved_bytes(&doc), before, "a refused removal changed the document: {what}");
        Document::open(Arc::new(before)).expect("the document still reads back");
    }
}

/// A file specification whose related files (`/RF`) are malformed is unknown: the scan counts it, and
/// removing attachments is refused with the document as it was, since the streams it names can't be
/// taken apart. The values are a group of names with no stream, a group with a name left without its
/// stream at the end, a stream with no name before it (alone, or after another stream), and a null (a
/// broken indirect value).
#[test]
fn a_malformed_related_file_value_refuses_attachment_removal() {
    for rf in [
        "<< /DOS [(x.txt)] >>",
        "<< /DOS [(x.txt) 9 0 R (y.txt)] >>",
        "<< /F [(rel.txt) (broken)] >>",
        "<< /F [9 0 R] >>",
        "<< /F [(rel.txt) 9 0 R 9 0 R] >>",
        "8 0 R",
    ] {
        let objs = || -> Vec<Vec<u8>> {
            vec![
                b"<< /Type /Catalog /Pages 2 0 R /Outlines 5 0 R >>".to_vec(),
                b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
                b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R >>".to_vec(),
                stream("", b"BT ET"),
                b"<< /Type /Outlines /First 6 0 R /Last 6 0 R /Count 1 >>".to_vec(),
                b"<< /Title (Launch) /Parent 5 0 R /A << /S /Launch /F 7 0 R >> >>".to_vec(),
                format!("<< /Type /Filespec /F (main.txt) /RF {rf} >>").into_bytes(),
                b"null".to_vec(),
                stream("", b"RELATED-SECRET"),
            ]
        };
        let mut doc = pdf(objs());
        assert_eq!(scan_only(&doc, &[Hidden::Attachments]), [(Hidden::Attachments, 1)], "{rf}: the malformed related files are counted");
        let before = saved_bytes(&doc);
        assert!(remove_hidden(&mut doc, &[Hidden::Attachments]).is_err(), "{rf}: attachments were removed past a malformed /RF");
        assert_eq!(saved_bytes(&doc), before, "{rf}: a refused removal changed the document");
        assert!(sanitize(&mut doc).is_err(), "{rf}: sanitize removed past a malformed /RF");
        Document::open(Arc::new(before)).expect("the document still reads back");
    }
}

/// A file specification whose related files are an indirect chain: `/RF` names a dictionary (object 8) that
/// names a group array (9), which holds the stream (10). `keep` is written in the catalog, and `owner` is
/// written in the stream's dictionary (a reference back into the chain).
fn indirect_related_chain(keep: &str, owner: &str) -> Document {
    pdf(vec![
        format!("<< /Type /Catalog /Pages 2 0 R /Outlines 5 0 R {keep} >>").into_bytes(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R >>".to_vec(),
        stream("", b"BT ET"),
        b"<< /Type /Outlines /First 6 0 R /Last 6 0 R /Count 1 >>".to_vec(),
        b"<< /Title (Launch) /Parent 5 0 R /A << /S /Launch /F 7 0 R >> >>".to_vec(),
        b"<< /Type /Filespec /F (main.txt) /RF 8 0 R >>".to_vec(),
        b"<< /F 9 0 R >>".to_vec(),
        b"[(related.txt) 10 0 R]".to_vec(),
        stream(owner, b"RELATED-SECRET"),
    ])
}

/// A related-file stream that reaches the removed values through an indirect group array is removed with the
/// attachments when nothing else names it, and when something else does (the stream itself, or the array it
/// sits in, kept in the catalog) removal refuses with the document as it was and the stream stays in the saved
/// file. Removing the `/RF` key alone is never reported as success. Cycles through the chain are read once: a
/// cycle the removed values alone hold is removed, and one something else also names refuses.
#[test]
fn an_indirect_related_file_chain_is_removed_only_when_solely_owned() {
    let cases: [(&str, &str, bool); 7] = [
        ("", "", true),
        ("/Keep 10 0 R", "", false),
        ("/Keep [10 0 R]", "", false),
        ("/Keep 9 0 R", "", false),
        ("", "/Owner 9 0 R", true),
        ("/Keep 9 0 R", "/Owner 9 0 R", false),
        ("", "/Owner 8 0 R", true),
    ];
    for (keep, owner, removed) in cases {
        let label = format!("keep {keep:?}, owner {owner:?}");
        let mut doc = indirect_related_chain(keep, owner);
        let before = saved_bytes(&doc);
        if removed {
            remove_hidden(&mut doc, &[Hidden::Attachments]).unwrap_or_else(|e| panic!("{label}: refused: {e:?}"));
            let bytes = saved_bytes(&doc);
            assert!(!holds(&bytes, "RELATED-SECRET"), "{label}: the related file survived attachments removal");
            assert!(holds(&bytes, "main.txt"), "{label}: the specification the action names was removed too");
            Document::open(Arc::new(bytes)).expect("the saved file reads back");
            let mut all = indirect_related_chain(keep, owner);
            sanitize(&mut all).unwrap_or_else(|e| panic!("{label}: sanitize refused: {e:?}"));
            assert!(!holds(&saved_bytes(&all), "RELATED-SECRET"), "{label}: sanitize left the related file in the saved file");
        } else {
            assert!(remove_hidden(&mut doc, &[Hidden::Attachments]).is_err(), "{label}: a related file was removed while something else names it");
            assert_eq!(saved_bytes(&doc), before, "{label}: a refused removal changed the document");
            assert!(holds(&before, "RELATED-SECRET"), "{label}: the retained stream is missing from the saved file");
            assert!(sanitize(&mut doc).is_err(), "{label}: sanitize removed a related file that something else names");
            assert_eq!(saved_bytes(&doc), before, "{label}: a refused sanitize changed the document");
        }
    }
}

/// A related-file chain whose stream (10) is itself a file specification's payload: the stream holds a direct
/// `/RF` of its own, naming stream 11. The removed values reach stream 10 through the chain, and hold its
/// direct `/RF` as well, so the reference to 11 is one occurrence that the seed and the reading would each
/// count. `keep` is written in the catalog; without it, stream 11 is named by that one occurrence alone.
fn overlapping_related_files(keep: &str) -> Document {
    pdf(vec![
        format!("<< /Type /Catalog /Pages 2 0 R /Outlines 5 0 R {keep} >>").into_bytes(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R >>".to_vec(),
        stream("", b"BT ET"),
        b"<< /Type /Outlines /First 6 0 R /Last 6 0 R /Count 1 >>".to_vec(),
        b"<< /Title (Launch) /Parent 5 0 R /A << /S /Launch /F 7 0 R >> >>".to_vec(),
        b"<< /Type /Filespec /F (main.txt) /RF 8 0 R >>".to_vec(),
        b"<< /F 9 0 R >>".to_vec(),
        b"[(related.txt) 10 0 R]".to_vec(),
        stream("/Type /Filespec /F (inner.txt) /RF << /F [(inner.txt) 11 0 R] >>", b"OUTER-SECRET"),
        stream("", b"INNER-SECRET"),
    ])
}

/// A related file's stream that is reached through a holder which holds a related file of its own is not
/// proven sole-owned: its reference is one occurrence that the removed values would count twice, so a
/// second reference elsewhere (here a catalog key) balanced the count and the stream survived the removal.
/// Removal refuses with the document as it was, the stream stays in the saved file, and Sanitize refuses too.
#[test]
fn a_related_file_reached_through_a_holder_of_its_own_related_file_refuses_removal() {
    for keep in ["", "/Keep 11 0 R"] {
        let mut doc = overlapping_related_files(keep);
        let before = saved_bytes(&doc);
        assert!(
            remove_hidden(&mut doc, &[Hidden::Attachments]).is_err(),
            "keep {keep:?}: attachments were removed over an overlapping related-file count"
        );
        assert_eq!(saved_bytes(&doc), before, "keep {keep:?}: a refused removal changed the document");
        assert!(holds(&before, "INNER-SECRET"), "keep {keep:?}: the retained stream is missing from the saved file");
        assert!(sanitize(&mut doc).is_err(), "keep {keep:?}: sanitize removed over an overlapping related-file count");
        assert_eq!(saved_bytes(&doc), before, "keep {keep:?}: a refused sanitize changed the document");
        Document::open(Arc::new(before)).expect("the document still reads back");
    }
}
