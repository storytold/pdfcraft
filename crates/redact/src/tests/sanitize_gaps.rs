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

/// A hidden template page (`/Names /Templates`) is not one of the document's pages, but it still
/// holds its content: full removal (Sanitize Document) takes it out of the saved file.
#[test]
fn a_hidden_template_page_goes_with_sanitize() {
    let objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R /Names << /Templates << /Names [(t) 5 0 R] >> >> >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R >>".to_vec(),
        stream("", b"BT ET"),
        b"<< /Type /Page /MediaBox [0 0 300 300] /Contents 6 0 R >>".to_vec(),
        stream("", b"BT /F1 10 Tf 10 100 Td (TEMPLATE-SECRET) Tj ET"),
    ];
    let mut doc = pdf(objs);
    assert!(saved_bytes(&doc).windows(15).any(|w| w == b"TEMPLATE-SECRET"), "the template page is in the file before");
    sanitize(&mut doc).unwrap();
    let bytes = saved_bytes(&doc);
    assert!(!bytes.windows(15).any(|w| w == b"TEMPLATE-SECRET"), "the hidden template page survived sanitize");
    Document::open(Arc::new(bytes)).expect("the sanitized file reads back");
}
