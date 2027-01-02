//! PDF/UA verification on synthetic files: a file that meets every checked condition, and the same
//! file broken one way at a time.

use std::collections::BTreeSet;

use pdfcraft_cos::{Dict, Object};

use super::checks::{NO_LANGUAGE, security};
use super::*;
use crate::structure;
use crate::tests::{pdf, stream};

/// The page's marked content: a heading, a figure, a decorative rule and a two-cell table.
const PAGE_OPS: &str = "/H1 << /MCID 0 >> BDC BT /F1 12 Tf 20 180 Td (Title) Tj ET EMC \
     /Figure << /MCID 1 >> BDC q 10 0 0 10 20 120 cm /Im Do Q EMC \
     /Artifact BMC 0 0 200 2 re f EMC \
     /TH << /MCID 2 >> BDC BT /F1 12 Tf 20 100 Td (A) Tj ET EMC \
     /TD << /MCID 3 >> BDC BT /F1 12 Tf 20 80 Td (1) Tj ET EMC";

const XMP_UA1: &str = "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\
     <rdf:Description rdf:about=\"\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\" xmlns:pdfuaid=\"http://www.aiim.org/pdfua/ns/id/\" pdfuaid:part=\"1\">\
     <dc:title><rdf:Alt><rdf:li xml:lang=\"x-default\">Quarterly report</rdf:li></rdf:Alt></dc:title>\
     </rdf:Description></rdf:RDF></x:xmpmeta>";

/// A one-page file that meets every condition PdfCraft checks: object n is `ua()[n - 1]`.
fn ua() -> Vec<String> {
    vec![
        // 1 catalog, 2 pages, 3 page, 4 content, 5 font
        "<< /Type /Catalog /Pages 2 0 R /Lang (en-US) /MarkInfo << /Marked true >> /StructTreeRoot 6 0 R \
         /ViewerPreferences << /DisplayDocTitle true >> /Metadata 9 0 R >>"
            .into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R /Tabs /S /Annots [10 0 R 11 0 R] /StructParents 0 \
         /Resources << /Font << /F1 5 0 R >> /XObject << /Im 12 0 R >> >> >>"
            .into(),
        stream(PAGE_OPS),
        "<< /Type /Font /Subtype /TrueType /BaseFont /Demo /FirstChar 32 /LastChar 32 /Widths [500] /Encoding /WinAnsiEncoding /FontDescriptor 13 0 R >>"
            .into(),
        // 6 structure tree root, 7 Document element, 8 info, 9 metadata
        "<< /Type /StructTreeRoot /K 7 0 R >>".into(),
        "<< /S /Document /Pg 3 0 R /K [\
         << /S /H1 /Pg 3 0 R /K 0 >> \
         << /S /Figure /Pg 3 0 R /Alt (A red square) /K 1 >> \
         << /S /Table /Pg 3 0 R /K [ << /S /TR /K [ << /S /TH /A << /O /Table /Scope /Column >> /K 2 >> ] >> \
            << /S /TR /K [ << /S /TD /K 3 >> ] >> ] >> \
         << /S /Link /Pg 3 0 R /K << /Type /OBJR /Obj 10 0 R >> >> \
         << /S /Form /Pg 3 0 R /K << /Type /OBJR /Obj 11 0 R >> >> ] >>"
            .into(),
        "<< /Title (Quarterly report) >>".into(),
        format!("<< /Type /Metadata /Subtype /XML /Length {} >>\nstream\n{XMP_UA1}\nendstream", XMP_UA1.len()),
        // 10 link, 11 field, 12 image, 13 font descriptor, 14 font program
        "<< /Type /Annot /Subtype /Link /Rect [20 20 80 40] /Contents (Our website) /StructParent 1 >>".into(),
        "<< /Type /Annot /Subtype /Widget /FT /Tx /T (name) /TU (Your name) /Rect [20 60 120 80] /StructParent 2 >>".into(),
        "<< /Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 /Length 1 >>\nstream\n\u{0}\nendstream"
            .into(),
        "<< /Type /FontDescriptor /FontName /Demo /Flags 32 /FontBBox [0 0 1000 1000] /ItalicAngle 0 /Ascent 800 /Descent -200 \
         /CapHeight 700 /StemV 80 /FontFile2 14 0 R >>"
            .into(),
        stream("not a real font program"),
    ]
}

const CATALOG: usize = 0;
const PAGE: usize = 2;
const CONTENT: usize = 3;
const TREE_ROOT: usize = 5;
const DOCUMENT: usize = 6;
const METADATA: usize = 8;
const LINK: usize = 9;
const FIELD: usize = 10;

fn verified(objs: &[String]) -> UaReport {
    verify(&pdf(objs, "/Info 8 0 R"), Part::Ua1)
}

fn failed(r: &UaReport) -> BTreeSet<&'static str> {
    r.with(Outcome::Failed).map(|x| x.condition.id).collect()
}

fn outcome(r: &UaReport, id: &str) -> Outcome {
    r.result(id).map_or(Outcome::NotChecked, |x| x.outcome)
}

fn messages(r: &UaReport, id: &str) -> Vec<String> {
    r.result(id).map(|x| x.findings.iter().map(|f| f.message.clone()).collect()).unwrap_or_default()
}

/// `objs` with the structure element `Document` holding `kids` (the content stays as it is).
fn with_kids(kids: &str) -> Vec<String> {
    let mut objs = ua();
    objs[DOCUMENT] = format!("<< /S /Document /Pg 3 0 R /K [{kids}] >>");
    objs
}

fn ids(list: &[&'static str]) -> BTreeSet<&'static str> {
    list.iter().copied().collect()
}

/// A metadata stream holding `xmp`.
fn metadata(xmp: &str) -> String {
    format!("<< /Type /Metadata /Subtype /XML /Length {} >>\nstream\n{xmp}\nendstream", xmp.len())
}

#[test]
fn a_conforming_file_fails_no_checked_condition_and_leaves_the_rest_to_a_person() {
    let r = verified(&ua());
    assert!(failed(&r).is_empty(), "{:#?}", r.with(Outcome::Failed).collect::<Vec<_>>());
    assert!(r.machine_checks_pass());
    assert_eq!(r.declared, Some(1));
    // Every Matterhorn condition, plus Tagged PDF; the PDF/UA-2 ones are not part of PDF/UA-1.
    assert_eq!(r.results.len(), 135);
    assert_eq!((r.count(Outcome::Passed), r.count(Outcome::Manual), r.count(Outcome::NotChecked)), (55, 47, 33));
    assert_eq!(r.result("13-005").map(|x| x.outcome), Some(Outcome::Manual), "only a person can judge it");
    assert_eq!(r.result("31-011").map(|x| x.outcome), Some(Outcome::NotChecked), "a machine check PdfCraft lacks is not passed");
}

#[test]
fn metadata_identification_and_title() {
    let mut objs = ua();
    objs[CATALOG] = objs[CATALOG].replace("/Metadata 9 0 R", "");
    assert_eq!(failed(&verified(&objs)), ids(&["06-001", "06-002", "06-003"]));

    let packet = |description: &str| {
        metadata(&format!(
            "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\" \
             xmlns:dc=\"http://purl.org/dc/elements/1.1/\" xmlns:pdfuaid=\"http://www.aiim.org/pdfua/ns/id/\">\
             <rdf:Description {description}</rdf:Description></rdf:RDF></x:xmpmeta>"
        ))
    };
    let mut objs = ua();
    objs[METADATA] = packet("rdf:about=\"\"><dc:title><rdf:Alt><rdf:li xml:lang=\"x-default\">Report</rdf:li></rdf:Alt></dc:title>");
    let r = verified(&objs);
    assert_eq!(failed(&r), ids(&["06-002"]));
    assert_eq!(messages(&r, "06-002"), ["The metadata doesn't identify the file as PDF/UA (pdfuaid:part)"]);

    objs[METADATA] = packet("rdf:about=\"\" pdfuaid:part=\"2\"><dc:title><rdf:Alt><rdf:li>Report</rdf:li></rdf:Alt></dc:title>");
    let r = verified(&objs);
    assert_eq!(failed(&r), ids(&["06-002"]));
    assert_eq!(messages(&r, "06-002"), ["The metadata identifies the file as PDF/UA-2, not PDF/UA-1"]);

    objs[METADATA] = packet("rdf:about=\"\"><pdfuaid:part>1</pdfuaid:part><dc:title><rdf:Alt><rdf:li> </rdf:li></rdf:Alt></dc:title>");
    assert_eq!(failed(&verified(&objs)), ids(&["06-003"]), "an element-form part counts, a blank title doesn't");
}

#[test]
fn the_window_must_show_the_title() {
    let mut objs = ua();
    objs[CATALOG] = objs[CATALOG].replace("/ViewerPreferences << /DisplayDocTitle true >>", "");
    assert_eq!(failed(&verified(&objs)), ids(&["07-001"]));
    objs[CATALOG] = ua()[CATALOG].replace("/DisplayDocTitle true", "/DisplayDocTitle false");
    assert_eq!(failed(&verified(&objs)), ids(&["07-002"]));
}

#[test]
fn tagged_pdf_and_suspects() {
    let mut objs = ua();
    objs[CATALOG] = objs[CATALOG].replace("/MarkInfo << /Marked true >>", "/MarkInfo << /Marked false /Suspects true >>");
    let r = verified(&objs);
    assert_eq!(failed(&r), ids(&["tagged-pdf", "08-003"]));
    assert_eq!(messages(&r, "tagged-pdf"), ["The document isn't marked as tagged (MarkInfo Marked)"]);
    // Without a structure tree nothing is tagged: the content, the link and the field neither.
    objs[CATALOG] = ua()[CATALOG].replace("/StructTreeRoot 6 0 R", "");
    let r = verified(&objs);
    assert_eq!(failed(&r), ids(&["tagged-pdf", "01-005", "28-010", "28-011"]));
    assert_eq!(messages(&r, "01-005"), ["The document isn't tagged, so none of its content is"]);
    // Unmarked content too: still one finding, the checker's.
    objs[CONTENT] = stream("BT /F1 12 Tf (stray) Tj ET");
    assert_eq!(messages(&verified(&objs), "01-005"), ["The document isn't tagged, so none of its content is"]);
}

#[test]
fn artifacts_and_tagged_content_must_not_nest() {
    let mut objs = ua();
    objs[CONTENT] = stream(
        "/P << /MCID 0 >> BDC BT /F1 12 Tf (a) Tj ET /Artifact BMC 0 0 5 5 re f EMC EMC \
         /Artifact << /Type /Pagination >> BDC /P << /MCID 1 >> BDC BT /F1 12 Tf (b) Tj ET EMC EMC \
         0 0 9 9 re f",
    );
    let r = verified(&objs);
    assert_eq!(failed(&r), ids(&["01-003", "01-004", "01-005"]));
    assert_eq!(messages(&r, "01-003"), ["Page 1: 1 artifact inside tagged content"]);
    assert_eq!(messages(&r, "01-004"), ["Page 1: 1 tagged content item inside an artifact"]);
    assert_eq!(messages(&r, "01-005"), ["Page 1: 1 untagged content item"]);
}

#[test]
fn a_form_xobject_with_marked_content_is_drawn_once() {
    let mut objs = ua();
    objs[PAGE] = objs[PAGE].replace("/XObject << /Im 12 0 R >>", "/XObject << /Im 12 0 R /Fm 15 0 R >>");
    objs[CONTENT] = stream("/Fm Do /Fm Do");
    objs.push(stream("/P << /MCID 0 >> BDC 0 0 5 5 re f EMC").replace("<< /Length", "<< /Type /XObject /Subtype /Form /BBox [0 0 9 9] /Length"));
    let r = verified(&objs);
    assert!(failed(&r).contains("30-002"), "{:?}", failed(&r));
    assert_eq!(messages(&r, "30-002"), ["A form XObject with marked content (MCIDs) is drawn 2 times"]);
    assert_eq!(r.result("30-002").and_then(|x| x.findings[0].object).map(|o| o.num), Some(15));
    // Drawn once, it is fine; so is one without MCIDs drawn twice.
    objs[CONTENT] = stream("/Fm Do");
    assert!(!failed(&verified(&objs)).contains("30-002"));
    objs[CONTENT] = stream("/Fm Do /Fm Do");
    objs[14] = stream("/Artifact BMC 0 0 5 5 re f EMC").replace("<< /Length", "<< /Type /XObject /Subtype /Form /BBox [0 0 9 9] /Length");
    assert!(!failed(&verified(&objs)).contains("30-002"));
}

#[test]
fn a_reference_xobject_is_not_allowed() {
    let mut objs = ua();
    objs.push("<< /Type /XObject /Subtype /Form /BBox [0 0 1 1] /Ref << /F (other.pdf) /Page 0 >> /Length 0 >>\nstream\n\nendstream".into());
    let r = verified(&objs);
    assert_eq!(failed(&r), ids(&["30-001"]));
    assert_eq!(r.result("30-001").and_then(|x| x.findings[0].object).map(|o| o.num), Some(15));
}

#[test]
fn the_role_map_reaches_pdf_1_7_standard_types() {
    let mut objs = with_kids(
        "<< /S /Heading1 /Pg 3 0 R /K 0 >> << /S /Figure /Alt (x) /K 1 >> << /S /Custom /K 2 >> << /S /Title /K 3 >> \
         << /S /Loop >> << /S /Link /K << /Type /OBJR /Obj 10 0 R >> >> << /S /Form /K << /Type /OBJR /Obj 11 0 R >> >>",
    );
    objs[TREE_ROOT] = "<< /Type /StructTreeRoot /K 7 0 R /RoleMap << /Heading1 /H1 /Span /P /Loop /Again /Again /Loop >> >>".into();
    let r = verified(&objs);
    assert_eq!(failed(&r), ids(&["02-001", "02-003", "02-004"]));
    // Title is standard in PDF 2.0 but not in PDF 1.7, so a PDF/UA-1 file must map it.
    assert_eq!(
        messages(&r, "02-001"),
        [
            "Structure type Again doesn't map to a standard type",
            "Structure type Custom doesn't map to a standard type",
            "Structure type Loop doesn't map to a standard type",
            "Structure type Title doesn't map to a standard type"
        ]
    );
    let mut circles = messages(&r, "02-003");
    circles.sort();
    assert_eq!(circles, ["Role map entry Again leads round in a circle", "Role map entry Loop leads round in a circle"]);
    assert_eq!(messages(&r, "02-004"), ["Standard structure type Span is remapped to P"]);
}

#[test]
fn only_the_entries_of_a_role_map_circle_are_named_circular() {
    // A and Z lead into the circle Loop → Again → Loop without being part of it: 02-003 names
    // Loop and Again, whichever order the map lists them in, and A and Z still fail 02-001,
    // as the two in the circle do, whether or not an element uses them.
    let kids = "<< /S /H1 /Pg 3 0 R /K 0 >> << /S /Figure /Alt (x) /K 1 >> << /S /A /K 2 >> << /S /P /K 3 >> \
                << /S /Z >> << /S /Link /K << /Type /OBJR /Obj 10 0 R >> >> << /S /Form /K << /Type /OBJR /Obj 11 0 R >> >>";
    for role_map in ["/A /Loop /Loop /Again /Again /Loop /Z /Again", "/Loop /Again /Again /Loop /Z /Again /A /Loop"] {
        let mut objs = with_kids(kids);
        objs[TREE_ROOT] = format!("<< /Type /StructTreeRoot /K 7 0 R /RoleMap << {role_map} >> >>");
        let r = verified(&objs);
        assert_eq!(failed(&r), ids(&["02-001", "02-003"]), "{role_map}");
        let mut circles = messages(&r, "02-003");
        circles.sort();
        assert_eq!(circles, ["Role map entry Again leads round in a circle", "Role map entry Loop leads round in a circle"], "{role_map}");
        assert_eq!(
            messages(&r, "02-001"),
            ["A", "Again", "Loop", "Z"].map(|t| format!("Structure type {t} doesn't map to a standard type")),
            "{role_map}"
        );
    }
}

#[test]
fn long_role_map_chains_are_followed_to_their_end_once() {
    let n = 20_000;
    let chain = |last: &str| (0..n).map(|i| format!("/T{i} /T{}", i + 1)).chain([format!("/T{n} /{last}")]).collect::<Vec<_>>().join(" ");
    let mut objs = with_kids(
        "<< /S /H1 /K 0 >> << /S /Figure /Alt (x) /K 1 >> << /S /T0 /K 2 >> << /S /P /K 3 >> \
         << /S /Link /K << /Type /OBJR /Obj 10 0 R >> >> << /S /Form /K << /Type /OBJR /Obj 11 0 R >> >>",
    );
    objs[TREE_ROOT] = format!("<< /Type /StructTreeRoot /K 7 0 R /RoleMap << {} >> >>", chain("P"));
    assert!(failed(&verified(&objs)).is_empty(), "T0 reaches P after {n} steps");
    // Closed into a circle, every entry leads round it, and T0 reaches no standard type.
    objs[TREE_ROOT] = format!("<< /Type /StructTreeRoot /K 7 0 R /RoleMap << {} >> >>", chain("T0"));
    let r = verified(&objs);
    assert_eq!(failed(&r), ids(&["02-001", "02-003"]));
    assert_eq!(messages(&r, "02-001").first().map(String::as_str), Some("Structure type T0 doesn't map to a standard type"));
    assert_eq!(messages(&r, "02-003").last().map(String::as_str), Some(format!("… and {} more", n + 1 - MAX_FINDINGS).as_str()));
}

#[test]
fn structure_elements_nest_as_iso_32000_says() {
    let objs = with_kids(
        "<< /S /H1 /K 0 >> << /S /Figure /Alt (x) /K 1 >> << /S /P /K 2 >> << /S /P /K 3 >> \
         << /S /Link /K << /Type /OBJR /Obj 10 0 R >> >> << /S /Form /K << /Type /OBJR /Obj 11 0 R >> >> \
         << /S /TBody >> << /S /TR >> << /S /TD >> << /S /LI >> << /S /LBody >> << /S /TOCI >> << /S /TOC /K [ << /S /TOCI >> << /S /P >> ] >> \
         << /S /RB >> << /S /Ruby /K [ << /S /RB >> << /S /RT >> ] >> << /S /WT >> << /S /Warichu /K << /S /WP >> >>",
    );
    let r = verified(&objs);
    assert_eq!(failed(&r), ids(&["09-004", "09-005", "09-006", "09-007", "09-008"]));
    // The checker's findings come first, then PDF/UA's own.
    assert_eq!(
        messages(&r, "09-004"),
        [
            "TR element on page 1: not in a Table, THead, TBody or TFoot",
            "TD element on page 1: not in a TR",
            "TBody element on page 1: not in a Table"
        ]
    );
    assert_eq!(messages(&r, "09-005"), ["LI element on page 1: not in an L (list)", "LBody element on page 1: not in an LI (list item)"]);
    assert_eq!(messages(&r, "09-006"), ["TOCI element on page 1: not in a TOC", "P element on page 1: not allowed directly in a TOC"]);
    assert_eq!(messages(&r, "09-007"), ["RB element on page 1: not in a Ruby"]);
    assert_eq!(messages(&r, "09-008"), ["WT element on page 1: not in a Warichu"]);
}

#[test]
fn headings_start_at_h1_skip_nothing_and_are_of_one_kind() {
    let kids = "<< /S /Figure /Alt (x) /K 1 >> << /S /P /K 2 >> << /S /P /K 3 >> \
                << /S /Link /K << /Type /OBJR /Obj 10 0 R >> >> << /S /Form /K << /Type /OBJR /Obj 11 0 R >> >>";
    let r = verified(&with_kids(&format!("<< /S /H2 /K 0 >> << /S /H4 >> {kids}")));
    assert_eq!(failed(&r), ids(&["14-002", "14-003"]));
    assert_eq!(messages(&r, "14-002"), ["H2 element on page 1: the first heading is an H2; headings should not skip levels"]);
    assert_eq!(messages(&r, "14-003"), ["H4 element on page 1: H4 follows an H2; headings should not skip levels"]);
    let r = verified(&with_kids(&format!("<< /S /H1 /K 0 >> << /S /Sect /K [ << /S /H >> << /S /P >> << /S /H >> ] >> {kids}")));
    assert_eq!(failed(&r), ids(&["14-006", "14-007"]));
    assert_eq!(messages(&r, "14-006"), ["Sect element on page 1: more than one H heading in it"]);
}

#[test]
fn header_cells_need_a_scope_unless_the_table_uses_headers() {
    let table = |th: &str, td: &str| {
        with_kids(&format!(
            "<< /S /H1 /K 0 >> << /S /Figure /Alt (x) /K 1 >> << /S /Table /K [ << /S /TR /K [ << /S /TH {th} /K 2 >> ] >> \
             << /S /TR /K [ << /S /TD {td} /K 3 >> ] >> ] >> \
             << /S /Link /K << /Type /OBJR /Obj 10 0 R >> >> << /S /Form /K << /Type /OBJR /Obj 11 0 R >> >>"
        ))
    };
    let r = verified(&table("", ""));
    assert_eq!(failed(&r), ids(&["15-003"]));
    assert_eq!(messages(&r, "15-003"), ["TH element on page 1: a header cell with no Scope, in a table that doesn't use Headers"]);
    assert!(failed(&verified(&table("/A << /O /Table /ID (h1) >>", "/A << /O /Table /Headers [(h1)] >>"))).is_empty());
}

#[test]
fn figures_and_formulas_need_alternate_text_and_notes_an_id() {
    let r = verified(&with_kids(
        "<< /S /H1 /K 0 >> << /S /Figure /K 1 >> << /S /Formula /K 2 >> << /S /Note /K 3 >> << /S /Note /ID (n1) >> << /S /Note /ID (n1) >> \
         << /S /Link /K << /Type /OBJR /Obj 10 0 R >> >> << /S /Form /K << /Type /OBJR /Obj 11 0 R >> >>",
    ));
    assert_eq!(failed(&r), ids(&["13-004", "17-002", "19-003", "19-004"]));
    assert_eq!(messages(&r, "19-004"), ["Note element on page 1: its ID is another Note's too"]);
}

#[test]
fn every_text_needs_a_language() {
    // No language anywhere: one finding per condition, not one per tag.
    let mut objs = ua();
    objs[CATALOG] = objs[CATALOG].replace("/Lang (en-US) ", "/Outlines << /First 15 0 R /Last 15 0 R >> ");
    objs[PAGE] = objs[PAGE].replace("/Annots [10 0 R 11 0 R]", "/Annots [10 0 R 11 0 R 16 0 R]");
    objs[DOCUMENT] = objs[DOCUMENT].replace("/Obj 11 0 R >> >> ]", "/Obj 11 0 R >> >> << /S /Annot /Pg 3 0 R /K << /Type /OBJR /Obj 16 0 R >> >> ]");
    objs.push("<< /Title (Intro) >>".into());
    objs.push("<< /Type /Annot /Subtype /Text /Rect [0 0 9 9] /Contents (A note) >>".into());
    let r = verified(&objs);
    assert_eq!(failed(&r), ids(&["11-001", "11-002", "11-003", "11-004", "11-005", "11-006"]));
    assert_eq!(messages(&r, "11-001"), [NO_LANGUAGE]);
    assert_eq!(messages(&r, "11-002"), [NO_LANGUAGE]);
    assert_eq!(
        messages(&r, "11-004"),
        ["Link annotation on page 1: its description has no language (Lang)", "Text annotation on page 1: its description has no language (Lang)"]
    );
    assert_eq!(messages(&r, "11-005"), ["Field \"name\" on page 1: its description has no language (Lang)"]);

    // A language on the Document element covers everything in it; the bookmarks and the
    // metadata still have none.
    objs[DOCUMENT] = objs[DOCUMENT].replacen("<< /S /Document", "<< /S /Document /Lang (en)", 1);
    assert_eq!(failed(&verified(&objs)), ids(&["11-003", "11-006"]));

    // With a language somewhere, the tags that have none are named one by one.
    objs[DOCUMENT] = ua()[DOCUMENT].replacen("<< /S /H1 /Pg 3 0 R /K 0 >>", "<< /S /H1 /Pg 3 0 R /Lang (en) /K 0 >>", 1);
    let r = verified(&objs);
    assert!(messages(&r, "11-001").contains(&"TH element on page 1: no language (Lang) on it, above it or on the document".to_string()));
    assert_eq!(messages(&r, "11-002"), ["Figure element on page 1: its alternate text, actual text or expansion has no language (Lang)"]);
    // Exactly the tags whose page content shows text: the Figure shows an image only, the Link
    // and Form tags hold only an annotation (OBJR), left to 11-004 and 11-005, and H1 has its own
    // language.
    let named: Vec<String> = messages(&r, "11-001").iter().map(|m| m.split(' ').next().unwrap_or_default().to_owned()).collect();
    assert_eq!(named, ["TH", "TD"]);
}

/// The tags that 11-001 names, by type, for `objs`.
fn without_language(objs: &[String]) -> Vec<String> {
    messages(&verified(objs), "11-001").iter().map(|m| m.split(' ').next().unwrap_or_default().to_owned()).collect()
}

#[test]
fn text_takes_its_language_from_marked_content_too() {
    // H1 sets a language, so the other tags are named one by one.
    let mut objs = ua();
    objs[CATALOG] = objs[CATALOG].replace("/Lang (en-US) ", "");
    objs[DOCUMENT] = objs[DOCUMENT].replacen("<< /S /H1 /Pg 3 0 R /K 0 >>", "<< /S /H1 /Pg 3 0 R /Lang (en) /K 0 >>", 1);
    let th = "/TH << /MCID 2 >> BDC BT /F1 12 Tf 20 100 Td (A) Tj ET EMC";
    let td = "/TD << /MCID 3 >> BDC BT /F1 12 Tf 20 80 Td (1) Tj ET EMC";
    let with_content = |th_ops: &str, td_ops: &str| {
        let mut objs = objs.clone();
        objs[CONTENT] = stream(&PAGE_OPS.replace(th, th_ops).replace(td, td_ops));
        objs
    };
    assert_eq!(without_language(&with_content(th, td)), ["TH", "TD"]);
    // A Span with a language around the text inside the TH's marked content (ISO 32000-1
    // §14.9.2.1), a language on the TD's own property list, and a Span around the TD's sequence.
    let th_spanned = "/TH << /MCID 2 >> BDC /Span << /Lang (en-US) >> BDC BT /F1 12 Tf 20 100 Td (A) Tj ET EMC EMC";
    assert_eq!(without_language(&with_content(th_spanned, td)), ["TD"]);
    assert_eq!(
        without_language(&with_content(th_spanned, "/TD << /MCID 3 /Lang (de) >> BDC BT /F1 12 Tf 20 80 Td (1) Tj ET EMC")),
        Vec::<String>::new()
    );
    let td_around = "/Span << /Lang (de) >> BDC /TD << /MCID 3 >> BDC BT /F1 12 Tf 20 80 Td (1) Tj ET EMC EMC";
    assert_eq!(without_language(&with_content(th_spanned, td_around)), Vec::<String>::new());
    // Covering part of the text is not enough.
    let half = "/TD << /MCID 3 >> BDC /Span << /Lang (de) >> BDC BT /F1 12 Tf 20 80 Td (1) Tj ET EMC BT 40 80 Td (2) Tj ET EMC";
    assert_eq!(without_language(&with_content(th_spanned, half)), ["TD"]);
    // A property list's language that isn't a language tag covers nothing.
    assert_eq!(without_language(&with_content(&th_spanned.replace("(en-US)", "(en_US)"), td_around)), ["TH"]);

    // No language on any tag, but on every text's marked content: nothing is missing.
    let mut bare = with_content(th_spanned, td_around);
    bare[DOCUMENT] = ua()[DOCUMENT].clone();
    bare[CONTENT] =
        stream(&PAGE_OPS.replace(th, th_spanned).replace(td, td_around).replace("/H1 << /MCID 0 >> BDC", "/H1 << /MCID 0 /Lang (en) >> BDC"));
    let r = verified(&bare);
    assert_eq!(outcome(&r, "11-001"), Outcome::Passed);
    // The figure's alternate text still has none.
    assert_eq!(messages(&r, "11-002"), [NO_LANGUAGE]);
}

#[test]
fn a_language_must_be_a_language_tag() {
    // The tag forms of the veraPDF corpus's 7.2-t29 files: catalog languages a verifier must
    // refuse, and ones it must accept.
    for bad in ["portugues-pt", "1-pt", "-pt", "nl-1234abcde", "пт-PT", "en--US", "en-", "en US", "en_US"] {
        assert!(!crate::content::is_language_tag(bad), "{bad}");
    }
    for good in ["portugue-pt", "p", "nd", "PT", "en-US", "zh-Hant-TW", "de-CH-1996", "x-klingon", "i-default", "sl-rozaj-biske"] {
        assert!(crate::content::is_language_tag(good), "{good}");
    }

    let mut objs = ua();
    objs[CATALOG] = objs[CATALOG].replace("/Lang (en-US)", "/Lang (1-pt)");
    let r = verified(&objs);
    assert_eq!(messages(&r, "11-001"), ["The document's language (Lang) 1-pt isn't a language tag"]);
    // A tag's language that isn't a language tag is named as such.
    objs[DOCUMENT] = objs[DOCUMENT].replacen("<< /S /H1 /Pg 3 0 R /K 0 >>", "<< /S /H1 /Pg 3 0 R /Lang (en) /K 0 >>", 1).replacen(
        "<< /S /TD /K 3 >>",
        "<< /S /TD /Lang (portugues-pt) /K 3 >>",
        1,
    );
    let r = verified(&objs);
    assert!(
        messages(&r, "11-001").contains(&"TD element on page 1: its language (Lang) isn't a language tag".to_string()),
        "{:?}",
        messages(&r, "11-001")
    );
}

#[test]
fn annotations_with_no_area_on_the_page_are_not_presented() {
    // On a 200 × 200 page: a note with a point for a rectangle (the veraPDF corpus's
    // [800 800 800 800]), a free text note beside the page, and a field of no width; none is
    // shown, so none needs a tag or a description. A note that is partly on the page is.
    let mut objs = ua();
    objs[PAGE] = objs[PAGE].replace("/Annots [10 0 R 11 0 R]", "/Annots [10 0 R 11 0 R 15 0 R 16 0 R 17 0 R 18 0 R]");
    objs.extend([
        "<< /Type /Annot /Subtype /Text /Rect [800 800 800 800] /F 4 >>".to_string(),
        "<< /Type /Annot /Subtype /FreeText /Rect [300 0 400 50] /F 4 /DA (/Helv 12 Tf 0 g) >>".into(),
        "<< /Type /Annot /Subtype /Widget /FT /Tx /T (hidden) /Rect [0 0 0 50] /F 4 >>".into(),
        "<< /Type /Annot /Subtype /Text /Rect [190 190 260 260] /F 4 >>".into(),
    ]);
    let r = verified(&objs);
    assert_eq!(failed(&r), ids(&["28-002", "28-004"]));
    assert_eq!(messages(&r, "28-002"), ["Text annotation on page 1 isn't tagged"]);
    assert_eq!(r.result("28-002").and_then(|x| x.findings[0].object).map(|o| o.num), Some(18));
}

#[test]
fn a_file_attachment_names_its_file_in_f_and_uf() {
    let attached = |fs: &str| {
        let mut objs = ua();
        objs[PAGE] = objs[PAGE].replace("/Annots [10 0 R 11 0 R]", "/Annots [10 0 R 11 0 R 15 0 R]");
        objs[DOCUMENT] =
            objs[DOCUMENT].replace("/Obj 11 0 R >> >> ]", "/Obj 11 0 R >> >> << /S /Annot /Pg 3 0 R /K << /Type /OBJR /Obj 15 0 R >> >> ]");
        objs.push(format!(
            "<< /Type /Annot /Subtype /FileAttachment /Rect [0 0 9 9] /Contents (Data) /StructParent 3 /FS << /Type /Filespec {fs} /EF << /F 16 0 R >> >> >>"
        ));
        failed(&verified(&objs))
    };
    assert!(attached("/F (a.csv) /UF (a.csv)").is_empty());
    // An empty string names no file (the veraPDF corpus's 7.18.7-t01-fail-c and -d).
    assert_eq!(attached("/F () /UF (a.csv)"), ids(&["28-016"]));
    assert_eq!(attached("/F (a.csv) /UF ()"), ids(&["28-016"]));
}

#[test]
fn tables_and_lists_hold_only_the_kids_iso_32000_allows() {
    let base = "<< /S /H1 /K 0 >> << /S /Figure /Alt (x) /K 1 >> << /S /P /K 2 >> << /S /P /K 3 >> \
                << /S /Link /K << /Type /OBJR /Obj 10 0 R >> >> << /S /Form /K << /Type /OBJR /Obj 11 0 R >> >>";
    let td = "<< /S /TD >>";
    let tables = [
        // A Span in a row.
        format!("<< /S /Table /K [ << /S /TR /K [ {td} << /S /Span >> ] >> ] >>"),
        // A Span in a row group, and a second THead.
        format!(
            "<< /S /Table /K [ << /S /THead /K [ << /S /TR /K {td} >> << /S /Span >> ] >> << /S /THead >> << /S /TBody /K << /S /TR /K {td} >> >> ] >>"
        ),
        // Rows directly in the table, and in a TBody.
        format!("<< /S /Table /K [ << /S /TR /K {td} >> << /S /TBody /K << /S /TR /K {td} >> >> ] >>"),
        // A Caption between rows, and a P in the table.
        format!("<< /S /Table /K [ << /S /TR /K {td} >> << /S /Caption >> << /S /TR /K {td} >> << /S /P >> ] >>"),
        // Rows of two cells and one, with a Caption last (allowed).
        format!("<< /S /Table /K [ << /S /TR /K [ {td} {td} ] >> << /S /TR /K {td} >> << /S /Caption >> ] >>"),
    ];
    let lists = [
        // A Span in a list item, a P in the list, and a Caption last.
        "<< /S /L /K [ << /S /LI /K [ << /S /Lbl >> << /S /LBody >> << /S /Span >> ] >> << /S /P >> << /S /Caption >> ] >>",
        // A Caption first and a nested list (allowed).
        "<< /S /L /K [ << /S /Caption >> << /S /LI >> << /S /L /K << /S /LI >> >> ] >>",
        // Labels outside list items, in a contents entry and in a section (allowed: ISO 32000-2
        // Table 368 makes Lbl a general type).
        "<< /S /TOC /K << /S /TOCI /K << /S /P /K << /S /Reference /K << /S /Link /K << /S /Lbl >> >> >> >> >> >> << /S /Sect /K << /S /Lbl >> >>",
    ];
    let r = verified(&with_kids(&format!("{base} {} {}", tables.join(" "), lists.join(" "))));
    assert_eq!(failed(&r), ids(&["09-004", "09-005"]));
    let set = |id| messages(&r, id).into_iter().collect::<BTreeSet<String>>();
    let want = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<BTreeSet<String>>();
    assert_eq!(
        set("09-004"),
        want(&[
            "Span element on page 1: not allowed directly inside TR",
            "Span element on page 1: not allowed directly inside THead",
            "THead element on page 1: a second THead in its table",
            "Table element on page 1: rows both directly in it and in THead, TBody or TFoot",
            "Caption element on page 1: not the first or last child of its table",
            "P element on page 1: not allowed directly inside Table",
        ])
    );
    assert_eq!(
        set("09-005"),
        want(&[
            "Span element on page 1: not allowed directly inside LI",
            "P element on page 1: not allowed directly inside L",
            "Caption element on page 1: not the first child of its list",
        ])
    );
}

#[test]
fn annotations_are_tagged_described_and_tab_in_structure_order() {
    let mut objs = ua();
    objs[PAGE] =
        objs[PAGE].replace("/Tabs /S ", "").replace("/Annots [10 0 R 11 0 R]", "/Annots [10 0 R 11 0 R 15 0 R 16 0 R 17 0 R 18 0 R 19 0 R 20 0 R]");
    objs[LINK] = "<< /Type /Annot /Subtype /Link /Rect [20 20 80 40] >>".into();
    objs[FIELD] = "<< /Type /Annot /Subtype /Widget /FT /Tx /T (name) /Rect [20 60 120 80] >>".into();
    objs[DOCUMENT] = objs[DOCUMENT]
        .replace("<< /S /Link /Pg 3 0 R", "<< /S /P /Pg 3 0 R")
        .replace("<< /S /Form /Pg 3 0 R /K << /Type /OBJR /Obj 11 0 R >> >>", "<< /S /P /K << /Type /OBJR /Obj 18 0 R >> >>");
    objs.extend([
        // 15 a note, 16 a trap network, 17 a printer's mark in the tree, 18 a tagged popup,
        // 19 a hidden note, 20 a file attachment whose file specification lacks UF
        "<< /Type /Annot /Subtype /Text /Rect [0 0 9 9] >>".to_string(),
        "<< /Type /Annot /Subtype /TrapNet /Rect [0 0 9 9] >>".into(),
        "<< /Type /Annot /Subtype /PrinterMark /Rect [0 0 9 9] /StructParent 5 >>".into(),
        "<< /Type /Annot /Subtype /Popup /Rect [0 0 9 9] >>".into(),
        "<< /Type /Annot /Subtype /Text /Rect [0 0 9 9] /F 2 >>".into(),
        "<< /Type /Annot /Subtype /FileAttachment /Rect [0 0 9 9] /Contents (Data) /FS << /Type /Filespec /F (a.csv) /EF << /F 16 0 R >> >> >>"
            .into(),
    ]);
    let r = verified(&objs);
    assert_eq!(failed(&r), ids(&["28-002", "28-004", "28-005", "28-007", "28-008", "28-010", "28-011", "28-012", "28-016", "28-017"]));
    assert_eq!(messages(&r, "28-011"), ["Link annotation on page 1 is in a P tag, not Link"]);
    assert_eq!(messages(&r, "28-010"), ["Form field on page 1 isn't tagged"]);
    assert_eq!(messages(&r, "28-002"), ["Text annotation on page 1 isn't tagged", "FileAttachment annotation on page 1 isn't tagged"]);
    assert_eq!(messages(&r, "28-004"), ["Text annotation on page 1 has no description (Contents), and its tag no alternate text"]);
    assert_eq!(messages(&r, "28-005"), ["Field \"name\" on page 1 has no description (TU), and its tag no alternate text"]);
    assert_eq!(r.result("28-012").map(|x| x.findings[0].bbox), Some(Some([20.0, 20.0, 80.0, 40.0])));
    assert_eq!(r.result("28-012").and_then(|x| x.findings[0].object).map(|o| o.num), Some(10));

    objs[PAGE] = ua()[PAGE].replace("/Tabs /S", "/Tabs /R");
    let r = verified(&objs);
    assert!(failed(&r).contains("28-009") && !failed(&r).contains("28-008"));
    assert_eq!(messages(&r, "28-009"), ["Page 1 has annotations and tabs in R order, not structure order (S)"]);

    // A field tagged, but not as a Form, and a described note tagged, but not as an Annot.
    let mut objs = ua();
    objs[PAGE] = objs[PAGE].replace("/Annots [10 0 R 11 0 R]", "/Annots [10 0 R 11 0 R 15 0 R]");
    objs[DOCUMENT] = objs[DOCUMENT]
        .replace("<< /S /Form /Pg 3 0 R", "<< /S /P /Pg 3 0 R")
        .replace("/Obj 11 0 R >> >> ]", "/Obj 11 0 R >> >> << /S /P /Pg 3 0 R /K << /Type /OBJR /Obj 15 0 R >> >> ]");
    objs.push("<< /Type /Annot /Subtype /Text /Rect [0 0 9 9] /Contents (A note) >>".into());
    let r = verified(&objs);
    assert_eq!(failed(&r), ids(&["28-002", "28-010"]));
    assert_eq!(messages(&r, "28-010"), ["Widget annotation on page 1 is in a P tag, not Form"]);
    assert_eq!(messages(&r, "28-002"), ["Text annotation on page 1 is in a P tag, not Annot"]);
}

#[test]
fn fonts_that_draw_text_are_embedded_and_map_to_unicode() {
    let mut objs = ua();
    objs[PAGE] = objs[PAGE].replace("/F1 5 0 R", "/F1 5 0 R /F2 15 0 R /F3 16 0 R");
    objs[CONTENT] = stream(&format!("{PAGE_OPS} /Artifact BMC BT /F2 9 Tf (x) Tj ET BT /F3 9 Tf 3 Tr <0001> Tj ET EMC"));
    objs.extend([
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_string(),
        "<< /Type /Font /Subtype /Type0 /BaseFont /Hidden /Encoding /Identity-H /DescendantFonts [17 0 R] >>".into(),
        "<< /Type /Font /Subtype /CIDFontType2 /BaseFont /Hidden /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> >>".into(),
    ]);
    let r = verified(&objs);
    // Helvetica draws text and isn't embedded. The Type 0 font only draws invisible text (3 Tr), so
    // it needn't be embedded, but its codes still have to map to Unicode.
    assert_eq!(failed(&r), ids(&["10-001", "31-009"]));
    assert_eq!(messages(&r, "31-009"), ["Font Helvetica on page 1 isn't embedded"]);
    assert!(messages(&r, "10-001")[0].contains("Hidden"));
}

#[test]
fn optional_content_embedded_files_and_xfa() {
    let mut objs = ua();
    objs[CATALOG] = objs[CATALOG].replace(
        "/Metadata 9 0 R",
        "/Metadata 9 0 R /OCProperties << /OCGs [] /D << /AS [] >> /Configs [ << /Name (Print) >> << >> ] >> \
         /Names << /EmbeddedFiles 15 0 R >> /AcroForm << /Fields [] /XFA [(config) 17 0 R] >>",
    );
    objs.extend([
        "<< /Kids [16 0 R 15 0 R] >>".to_string(),
        "<< /Names [(data.csv) << /Type /Filespec /F (data.csv) /EF << >> >> (ok.csv) << /Type /Filespec /F (ok.csv) /UF (ok.csv) >>] >>".into(),
        stream("<config><acrobat><acrobat7><dynamicRender>\n required </dynamicRender></acrobat7></acrobat></config>"),
    ]);
    let r = verified(&objs);
    assert_eq!(failed(&r), ids(&["20-001", "20-002", "20-003", "21-001", "25-001"]));
    assert_eq!(messages(&r, "20-001"), ["Optional content configuration 2 has no Name"]);
    assert_eq!(messages(&r, "21-001"), ["Embedded file \"data.csv\": its file specification lacks F or UF"]);
    // An AS entry in one of the other configurations is found too.
    let mut objs = ua();
    objs[CATALOG] = objs[CATALOG]
        .replace("/Metadata 9 0 R", "/Metadata 9 0 R /OCProperties << /OCGs [] /D << /Name (View) >> /Configs [ << /Name (Print) /AS [] >> ] >>");
    assert_eq!(failed(&verified(&objs)), ids(&["20-003"]));
}

#[test]
fn encryption_must_permit_assistive_technology() {
    let doc = pdf(&ua(), "/Info 8 0 R");
    let check = |p: Option<i64>| {
        let mut encrypt = Dict::new();
        encrypt.set("Filter", Object::name("Standard"));
        if let Some(p) = p {
            encrypt.set("P", Object::Int(p));
        }
        let mut c = Collected::default();
        security(&doc, &encrypt, &mut c);
        ["26-001", "26-002"].into_iter().filter(|id| c.failed(id)).collect::<Vec<_>>()
    };
    assert_eq!(check(None), ["26-001"]);
    assert_eq!(check(Some(-3904)), ["26-002"], "bit 10 clear");
    assert!(check(Some(-3904 | 1 << 9)).is_empty());
    assert!(check(Some(-4)).is_empty(), "everything allowed");
}

#[test]
fn pdf_ua_2_checks_its_identification_and_version_and_what_it_keeps() {
    // A PDF/UA-1 file is not a PDF/UA-2 one.
    let r = verify(&pdf(&ua(), "/Info 8 0 R"), Part::Ua2);
    assert_eq!(r.part, Part::Ua2);
    assert_eq!(failed(&r), ids(&["ua2-identification", "ua2-pdf-version"]));
    assert_eq!(
        messages(&r, "ua2-identification"),
        ["The metadata identifies the file as PDF/UA-1, not PDF/UA-2", "The metadata has no PDF/UA revision year (pdfuaid:rev)"]
    );
    assert_eq!(messages(&r, "ua2-pdf-version"), ["The file is PDF 1.7, not PDF 2.0"]);
    assert!(r.result("06-002").is_none(), "PDF/UA-2 has its own identification");
    assert_eq!(outcome(&r, "09-004"), Outcome::NotChecked, "PDF 2.0 changed the nesting rules");
    assert_eq!(outcome(&r, "13-004"), Outcome::Passed);

    let mut objs = ua();
    let xmp = XMP_UA1.replace("pdfuaid:part=\"1\"", "pdfuaid:part=\"2\" pdfuaid:rev=\"2024\"");
    objs[METADATA] = format!("<< /Type /Metadata /Subtype /XML /Length {} >>\nstream\n{xmp}\nendstream", xmp.len());
    objs[CATALOG] = objs[CATALOG].replace("/Type /Catalog", "/Type /Catalog /Version /2.0");
    let doc = pdf(&objs, "/Info 8 0 R");
    let r = verify(&doc, Part::Ua2);
    assert!(failed(&r).is_empty(), "{:?}", failed(&r));
    assert_eq!(r.declared, Some(2));
    assert_eq!(Part::for_declared(r.declared), Part::Ua2);
    // A failure PDF/UA-2 keeps is still found.
    objs[DOCUMENT] = objs[DOCUMENT].replace(" /Alt (A red square)", "");
    assert_eq!(failed(&verify(&pdf(&objs, "/Info 8 0 R"), Part::Ua2)), ids(&["13-004"]));
}

#[test]
fn long_lists_of_findings_are_cut_and_counted() {
    let cells = vec!["<< /S /TH >>"; 450].join(" ");
    let objs = with_kids(&format!(
        "<< /S /H1 /K 0 >> << /S /Figure /Alt (x) /K 1 >> << /S /P /K 2 >> << /S /P /K 3 >> \
         << /S /Link /K << /Type /OBJR /Obj 10 0 R >> >> << /S /Form /K << /Type /OBJR /Obj 11 0 R >> >> \
         << /S /Table /K [ << /S /TR /K [{cells}] >> ] >>"
    ));
    let r = verified(&objs);
    let found = &r.result("15-003").map(|x| x.findings.clone()).unwrap_or_default();
    assert_eq!(found.len(), MAX_FINDINGS + 1);
    assert_eq!(found[MAX_FINDINGS].message, "… and 250 more");
}

#[test]
fn malformed_structures_end_without_hanging() {
    // A name tree whose kid is itself, a role map that maps a type to itself, and an XFA entry
    // that is no stream.
    let mut objs = ua();
    objs[CATALOG] = objs[CATALOG].replace("/Metadata 9 0 R", "/Metadata 9 0 R /Names << /EmbeddedFiles 15 0 R >> /AcroForm << /XFA 42 >>");
    objs[TREE_ROOT] = "<< /Type /StructTreeRoot /K 7 0 R /RoleMap << /Self /Self >> >>".into();
    objs.push("<< /Kids [15 0 R 15 0 R] /Names [(a)] >>".into());
    let r = verified(&objs);
    assert_eq!(failed(&r), ids(&["02-001", "02-003"]));
    assert_eq!(outcome(&r, "25-001"), Outcome::NotChecked, "what the XFA entry holds is not known");
}

#[test]
fn the_condition_table_is_the_matterhorn_protocol() {
    let matterhorn: Vec<&Condition> = CONDITIONS.iter().filter(|c| c.matterhorn).collect();
    assert_eq!(matterhorn.len(), 134, "136 conditions less 23-001 and 27-001, which ask for no test");
    assert_eq!(matterhorn.iter().filter(|c| c.how == How::Machine).count(), 87);
    assert_eq!(matterhorn.iter().filter(|c| c.how == How::Human).count(), 47);
    let unique: BTreeSet<&str> = CONDITIONS.iter().map(|c| c.id).collect();
    assert_eq!(unique.len(), CONDITIONS.len(), "ids are unique");
    for c in CONDITIONS {
        assert!(c.how == How::Machine || !c.checked, "{} is a person's judgement", c.id);
        assert!(c.section == "UA2" || c.section.starts_with("UA1:"), "{}", c.id);
        if c.matterhorn {
            let digits: Vec<bool> = c.id.chars().map(|ch| ch.is_ascii_digit()).collect();
            assert_eq!(digits, [true, true, false, true, true, true], "{}", c.id);
        }
    }
    assert_eq!(Condition::by_id("28-008").map(Condition::clause).as_deref(), Some("ISO 14289-1 7.18.3"));
    assert_eq!(Condition::by_id("06-002").map(Condition::clause).as_deref(), Some("ISO 14289-1 5"));
    assert_eq!(Condition::by_id("ua2-pdf-version").map(Condition::clause).as_deref(), Some("ISO 14289-2"));
}

/// Every condition marked as checked is one the code reports, and every id the code reports is a
/// condition marked as checked: the table and the checks can't drift apart.
#[test]
fn the_checks_and_the_table_agree() {
    let source = concat!(include_str!("checks.rs"), include_str!("annots.rs"), include_str!("roles.rs"));
    // An id is a quoted `NN-NNN`, or one of our own three.
    let mut reported: BTreeSet<&str> = source
        .as_bytes()
        .windows(8)
        .enumerate()
        .filter(|(_, w)| w[0] == b'"' && w[7] == b'"' && w[3] == b'-' && [1, 2, 4, 5, 6].iter().all(|i| w[*i].is_ascii_digit()))
        .filter_map(|(at, _)| source.get(at + 1..at + 7))
        .collect();
    for own in ["tagged-pdf", "ua2-identification", "ua2-pdf-version"] {
        if source.contains(&format!("\"{own}\"")) {
            reported.insert(own);
        }
    }
    let checked: BTreeSet<&str> = CONDITIONS.iter().filter(|c| c.checked).map(|c| c.id).collect();
    assert_eq!(reported, checked);
}

const FIGURE: &str = "<< /S /Figure /Pg 3 0 R /Alt (A red square) /K 1 >>";

#[test]
fn an_unreadable_xfa_packet_leaves_the_condition_undecided() {
    let mut objs = ua();
    objs[CATALOG] = objs[CATALOG].replace("/Metadata 9 0 R", "/Metadata 9 0 R /AcroForm << /Fields [] /XFA [(config) 15 0 R] >>");
    objs.push("<< /Filter /NoSuchFilter /Length 4 >>\nstream\nzzzz\nendstream".into());
    let r = verified(&objs);
    assert_eq!(outcome(&r, "25-001"), Outcome::NotChecked);
    assert!(failed(&r).is_empty());
}

#[test]
fn a_file_specification_without_an_embedded_file_is_not_held_to_f_and_uf() {
    let mut objs = ua();
    let attach = |fs: &str| format!("<< /Type /Annot /Subtype /FileAttachment /Rect [20 90 40 110] /Contents (x) /StructParent 3 /FS {fs} >>");
    objs[PAGE] = objs[PAGE].replace("/Annots [10 0 R 11 0 R]", "/Annots [10 0 R 11 0 R 15 0 R]");
    add_kid(&mut objs, "<< /S /Annot /Pg 3 0 R /K << /Type /OBJR /Obj 15 0 R >> >>");
    objs.push(attach("<< /Type /Filespec /F (a.txt) >>"));
    assert!(!failed(&verified(&objs)).contains("28-016"));
    objs[14] = attach("<< /Type /Filespec /F (a.txt) /EF << /F 16 0 R >> >>");
    assert!(failed(&verified(&objs)).contains("28-016"));
    objs[14] = attach("<< /Type /Filespec /F (a.txt) /UF () /EF << /F 16 0 R >> >>");
    assert!(failed(&verified(&objs)).contains("28-016"), "an empty UF names no file");
}

#[test]
fn a_hidden_trap_network_is_not_reported() {
    let mut objs = ua();
    objs[PAGE] = objs[PAGE].replace("/Annots [10 0 R 11 0 R]", "/Annots [10 0 R 11 0 R 15 0 R]");
    objs.push("<< /Type /Annot /Subtype /TrapNet /Rect [20 90 40 110] /F 2 >>".into());
    assert!(!failed(&verified(&objs)).contains("28-007"));
    objs[14] = "<< /Type /Annot /Subtype /TrapNet /Rect [20 90 40 110] >>".into();
    assert!(failed(&verified(&objs)).contains("28-007"));
}

#[test]
fn each_widget_of_a_field_needs_a_language_for_its_description() {
    let mut objs = ua();
    objs[CATALOG] = objs[CATALOG].replace("/Lang (en-US) ", "");
    objs[PAGE] = objs[PAGE].replace("/Annots [10 0 R 11 0 R]", "/Annots [10 0 R 11 0 R 15 0 R]");
    // The first widget's tag has a language; the second's has none.
    objs[DOCUMENT] = objs[DOCUMENT].replace("<< /S /Form /Pg 3 0 R", "<< /S /Form /Lang (en) /Pg 3 0 R");
    add_kid(&mut objs, "<< /S /Form /Pg 3 0 R /K << /Type /OBJR /Obj 15 0 R >> >>");
    objs.push("<< /Type /Annot /Subtype /Widget /Parent 11 0 R /Rect [20 90 40 110] /StructParent 3 >>".into());
    assert!(failed(&verified(&objs)).contains("11-005"));
}

/// Append a kid to the Document element of `ua()`.
fn add_kid(objs: &mut [String], kid: &str) {
    let head = objs[DOCUMENT].trim_end_matches("] >>").to_string();
    objs[DOCUMENT] = format!("{head} {kid} ] >>");
}

#[test]
fn a_figures_alternate_text_must_be_its_own() {
    let mut objs = ua();
    objs[DOCUMENT] = objs[DOCUMENT].replace(FIGURE, "<< /S /Sect /Alt (A section) /K [ << /S /Figure /Pg 3 0 R /K 1 >> ] >>");
    assert!(failed(&verified(&objs)).contains("13-004"), "an ancestor's alternate text isn't the figure's");
}

#[test]
fn ruby_and_warichu_take_only_their_own_parts() {
    let mut objs = ua();
    objs[DOCUMENT] =
        objs[DOCUMENT].replace(FIGURE, &format!("{FIGURE} << /S /Ruby /K [ << /S /RB >> << /S /RT >> ] >> << /S /Warichu /K [ << /S /WT >> ] >>"));
    assert!(failed(&verified(&objs)).is_empty());
    objs[DOCUMENT] = objs[DOCUMENT].replace("<< /S /RT >>", "<< /S /P >>").replace("<< /S /WT >>", "<< /S /P >>");
    let r = verified(&objs);
    assert!(failed(&r).is_superset(&ids(&["09-007", "09-008"])), "{:?}", failed(&r));
}

#[test]
fn class_supplied_table_attributes_count() {
    let mut objs = ua();
    objs[TREE_ROOT] = "<< /Type /StructTreeRoot /K 7 0 R /ClassMap << /Hdr << /O /Table /Scope /Column >> >> >>".into();
    objs[DOCUMENT] = objs[DOCUMENT].replace("/TH /A << /O /Table /Scope /Column >> /K 2", "/TH /C /Hdr /K 2");
    let r = verified(&objs);
    assert!(failed(&r).is_empty(), "{:?}", failed(&r));
    objs[TREE_ROOT] = "<< /Type /StructTreeRoot /K 7 0 R >>".into();
    assert!(!failed(&verified(&objs)).is_empty(), "the class is what supplies the scope");
}

#[test]
fn marked_content_no_element_holds_is_not_tagged() {
    let mut objs = ua();
    objs[DOCUMENT] = objs[DOCUMENT].replace(FIGURE, "");
    let r = verified(&objs);
    assert!(failed(&r).contains("01-005"));
    assert!(messages(&r, "01-005")[0].contains("marked content 1"));
}

#[test]
fn a_section_under_a_row_is_reported_once() {
    let mut objs = ua();
    objs[DOCUMENT] = objs[DOCUMENT].replace("<< /S /TD /K 3 >>", "<< /S /TD /K 3 >> << /S /TBody >>");
    let r = verified(&objs);
    assert_eq!(messages(&r, "09-004").len(), 1, "{:?}", messages(&r, "09-004"));
}

#[test]
fn content_that_was_not_all_read_is_not_a_pass() {
    let mut objs = ua();
    let ops = format!("{PAGE_OPS} {}", "/Fm Do ".repeat(50_100));
    objs[CONTENT] = stream(&ops);
    objs[PAGE] = objs[PAGE].replace("/XObject << /Im 12 0 R >>", "/XObject << /Im 12 0 R /Fm 15 0 R >>");
    objs.push("<< /Type /XObject /Subtype /Form /BBox [0 0 1 1] /Length 1 >>\nstream\n \nendstream".into());
    let r = verified(&objs);
    assert!(failed(&r).is_empty(), "{:?}", failed(&r));
    assert_eq!(outcome(&r, "01-003"), Outcome::NotChecked);
    assert_eq!(outcome(&r, "31-009"), Outcome::NotChecked);
}

#[test]
fn a_structure_tree_cut_short_is_not_a_pass() {
    let mut objs = ua();
    add_kid(&mut objs, "15 0 R");
    for i in 0..300 {
        objs.push(format!("<< /S /Sect /K [{} 0 R] >>", 16 + i));
    }
    let r = verified(&objs);
    assert_eq!(outcome(&r, "13-004"), Outcome::NotChecked);
    // Content the cut-off part of the tree may hold is not reported as untagged.
    assert_eq!(outcome(&r, "01-005"), Outcome::NotChecked);
    assert!(failed(&r).is_empty(), "{:?}", failed(&r));
}

#[test]
fn the_declared_part_is_read_within_limits() {
    assert_eq!(declared_part(&pdf(&ua(), "/Info 8 0 R")), Some(1));
    let mut objs = ua();
    let xmp = XMP_UA1.replace("pdfuaid:part=\"1\"", "pdfuaid:part=\"2\"");
    objs[METADATA] = format!("<< /Type /Metadata /Subtype /XML /Length {} >>\nstream\n{xmp}\nendstream", xmp.len());
    assert_eq!(declared_part(&pdf(&objs, "/Info 8 0 R")), Some(2));
}

#[test]
fn an_annotations_tag_needs_alt_not_just_actual_text() {
    let mut objs = ua();
    objs[PAGE] = objs[PAGE].replace("/Annots [10 0 R 11 0 R]", "/Annots [10 0 R 11 0 R 15 0 R]");
    add_kid(&mut objs, "<< /S /Annot /Pg 3 0 R /ActualText (note) /K << /Type /OBJR /Obj 15 0 R >> >>");
    objs.push("<< /Type /Annot /Subtype /Text /Rect [20 90 40 110] /StructParent 3 >>".into());
    assert!(failed(&verified(&objs)).contains("28-004"), "actual text doesn't describe an annotation");
    objs[DOCUMENT] = objs[DOCUMENT].replace("/ActualText (note)", "/Alt (note)");
    assert!(!failed(&verified(&objs)).contains("28-004"));
}

#[test]
fn a_long_role_chain_still_reaches_figure() {
    let mut objs = ua();
    objs[TREE_ROOT] = {
        let map: String = (0..20).map(|i| format!("/T{i} /T{}", i + 1)).collect::<Vec<_>>().join(" ") + " /T20 /Figure";
        format!("<< /Type /StructTreeRoot /K 7 0 R /RoleMap << {map} >> >>")
    };
    objs[DOCUMENT] = objs[DOCUMENT].replace(FIGURE, "<< /S /T0 /Pg 3 0 R /K 1 >>");
    assert!(failed(&verified(&objs)).contains("13-004"));
}

#[test]
fn content_in_another_stream_leaves_its_language_undecided() {
    let mut objs = ua();
    objs[CATALOG] = objs[CATALOG].replace("/Lang (en-US) ", "");
    objs[DOCUMENT] = objs[DOCUMENT].replacen("<< /S /H1 /Pg 3 0 R", "<< /S /H1 /Lang (en) /Pg 3 0 R", 1);
    add_kid(&mut objs, "<< /S /P /Pg 3 0 R /K [ 1 << /Type /MCR /Stm 15 0 R /MCID 0 >> ] >>");
    objs.push(stream("BT ET"));
    all_but_p_have_a_language(&mut objs);
    let r = verified(&objs);
    assert!(!failed(&r).contains("11-001"), "{:?}", messages(&r, "11-001"));
    assert_eq!(outcome(&r, "11-001"), Outcome::NotChecked);
}

#[test]
fn marked_content_that_was_not_read_is_not_failed_for_its_language() {
    // Another tag sets a language; the P tag holds marked content on a page whose stream can't be read.
    let mut objs = ua();
    objs[CATALOG] = objs[CATALOG].replace("/Lang (en-US) ", "");
    objs[DOCUMENT] = objs[DOCUMENT].replacen("<< /S /H1 /Pg 3 0 R", "<< /S /H1 /Lang (en) /Pg 3 0 R", 1);
    add_kid(&mut objs, "<< /S /P /Pg 3 0 R /K 7 >>");
    all_but_p_have_a_language(&mut objs);
    let r = verified(&objs);
    assert!(!failed(&r).contains("11-001"), "{:?}", messages(&r, "11-001"));
    assert_eq!(outcome(&r, "11-001"), Outcome::NotChecked);
    // Text that was read stays failed.
    objs[CONTENT] = stream(&format!("{PAGE_OPS} /P << /MCID 7 >> BDC BT /F1 12 Tf 20 20 Td (read) Tj ET EMC"));
    assert_eq!(without_language(&objs), ["P"]);
}

#[test]
fn artifact_text_in_marked_content_needs_no_language() {
    let mut objs = ua();
    objs[CATALOG] = objs[CATALOG].replace("/Lang (en-US) ", "");
    objs[DOCUMENT] = objs[DOCUMENT].replacen("<< /S /Document", "<< /S /Document /Lang (en)", 1);
    objs[CONTENT] = stream(&format!("{PAGE_OPS} /P << /MCID 9 >> BDC /Artifact BMC BT /F1 12 Tf 20 20 Td (footer) Tj ET EMC EMC"));
    let r = verified(&objs);
    assert!(!failed(&r).contains("11-001"), "{:?}", messages(&r, "11-001"));
    assert_eq!(outcome(&r, "11-001"), Outcome::Passed);
    // The marked content is still in no element.
    assert!(failed(&r).contains("01-005"));
}

#[test]
fn artifact_text_in_a_tags_marked_content_does_not_fail_that_tag() {
    let mut objs = ua();
    objs[CATALOG] = objs[CATALOG].replace("/Lang (en-US) ", "");
    objs[DOCUMENT] = objs[DOCUMENT].replacen("<< /S /H1 /Pg 3 0 R", "<< /S /H1 /Lang (en) /Pg 3 0 R", 1);
    add_kid(&mut objs, "<< /S /P /Pg 3 0 R /K 9 >>");
    all_but_p_have_a_language(&mut objs);
    objs[CONTENT] = stream(&format!("{PAGE_OPS} /P << /MCID 9 >> BDC /Artifact BMC BT /F1 12 Tf 20 20 Td (footer) Tj ET EMC EMC"));
    assert_eq!(without_language(&objs), Vec::<String>::new());
}

/// `objs` with a language on every tag but the added P, so only that tag can fail 11-001.
fn all_but_p_have_a_language(objs: &mut [String]) {
    objs[DOCUMENT] = objs[DOCUMENT].replace("<< /S /TH ", "<< /S /TH /Lang (en) ").replace("<< /S /TD ", "<< /S /TD /Lang (en) ");
}

/// `ua()` with a third annotation, object 15, held by a kid `tag` of the Document element.
fn with_annotation(annotation: &str, tag: &str) -> Vec<String> {
    let mut objs = ua();
    objs[PAGE] = objs[PAGE].replace("/Annots [10 0 R 11 0 R]", "/Annots [10 0 R 11 0 R 15 0 R]");
    add_kid(&mut objs, tag);
    objs.push(annotation.into());
    objs
}

#[test]
fn every_widget_of_a_field_is_judged_by_its_own_tag() {
    // A field without a tooltip (TU) with two widgets: each needs an Alt on the tag around it.
    let form = |alt: &str, obj: u32| format!("<< /S /Form {alt} /Pg 3 0 R /K << /Type /OBJR /Obj {obj} 0 R >> >>");
    let widgets = |first: &str, second: &str| {
        let widget = "<< /Type /Annot /Subtype /Widget /Parent 11 0 R /Rect [20 90 40 110] /StructParent 3 >>";
        let mut objs = with_annotation(widget, &form(second, 15));
        objs[FIELD] = objs[FIELD].replace("/TU (Your name) ", "");
        objs[DOCUMENT] = objs[DOCUMENT].replace(&form("", 11).replace("  ", " "), &form(first, 11));
        verified(&objs)
    };
    let alt = "/Alt (Your name)";
    assert!(failed(&widgets(alt, alt)).is_empty(), "{:?}", failed(&widgets(alt, alt)));
    assert_eq!(failed(&widgets(alt, "")), ids(&["28-005"]), "the second widget");
    assert_eq!(failed(&widgets("", alt)), ids(&["28-005"]), "the first widget");
    assert_eq!(messages(&widgets("", ""), "28-005").len(), 1, "one finding a field");
}

#[test]
fn a_file_attachment_that_is_not_shown_is_exempt() {
    let attached = |entries: &str| {
        let annotation = format!(
            "<< /Type /Annot /Subtype /FileAttachment {entries} /Contents (x) /StructParent 3 /FS << /Type /Filespec /F (a.csv) /EF << /F 14 0 R >> >> >>"
        );
        failed(&verified(&with_annotation(&annotation, "<< /S /Annot /Pg 3 0 R /K << /Type /OBJR /Obj 15 0 R >> >>")))
    };
    assert_eq!(attached("/Rect [20 90 40 110]"), ids(&["28-016"]));
    assert!(!attached("/Rect [20 90 40 110] /F 2").contains("28-016"), "hidden");
    assert!(!attached("/Rect [900 900 920 920]").contains("28-016"), "outside the crop box");
}

#[test]
fn a_page_with_no_annotation_shown_needs_no_tab_order() {
    let page_with = |tabs: &str, entries: &str| {
        let annotation = format!("<< /Type /Annot {entries} /Contents (x) >>");
        let mut objs = with_annotation(&annotation, "<< /S /P >>");
        let page = objs.iter_mut().find(|o| o.contains("/Annots")).unwrap();
        *page = page.replace("/Tabs /S", tabs).replace("/Annots [", "/Annots [ 15 0 R ] /Was [");
        let failed = failed(&verified(&objs));
        failed.contains(if tabs.is_empty() { "28-008" } else { "28-009" })
    };
    let page = |entries: &str| page_with("", entries);
    assert!(page_with("/Tabs /R", "/Subtype /Square /Rect [20 90 40 110]"));
    assert!(!page_with("/Tabs /R", "/Subtype /Square /Rect [20 90 40 110] /F 2"), "hidden");
    assert!(page("/Subtype /Square /Rect [20 90 40 110]"));
    assert!(!page("/Subtype /Square /Rect [20 90 40 110] /F 2"), "hidden");
    assert!(!page("/Subtype /Square /Rect [900 900 920 920]"), "outside the crop box");
    assert!(!page("/Subtype /Popup /Rect [20 90 40 110]"), "a popup");
}

#[test]
fn kids_behind_references_are_read() {
    // The Document's kids, and a cell's marked content, each behind a reference.
    let mut objs = ua();
    let kids = objs[DOCUMENT].split_once("/K ").map(|(_, k)| k.trim_end_matches(" >>").to_string()).unwrap();
    objs[DOCUMENT] = "<< /S /Document /Pg 3 0 R /K 15 0 R >>".into();
    let cells = kids.replace("/S /TD /K 3", "/S /TD /K 16 0 R").replace("/Column >> /K 2", "/Column >> /K 17 0 R");
    objs.extend([cells, "3".into(), "[2]".into()]);
    let r = verified(&objs);
    assert!(failed(&r).is_empty(), "{:?}", r.with(Outcome::Failed).collect::<Vec<_>>());
    assert_eq!(outcome(&r, "01-005"), Outcome::Passed);
    // What is wrong in there is found.
    objs[14] = objs[14].replace("/Alt (A red square)", "");
    assert_eq!(failed(&verified(&objs)), ids(&["13-004"]));
}

#[test]
fn a_kids_array_shared_or_circular_is_not_a_pass() {
    let mut objs = ua();
    add_kid(&mut objs, "<< /S /P /K 15 0 R >> << /S /P /K 15 0 R >>");
    objs.push("[]".into());
    let r = verified(&objs);
    assert_eq!(outcome(&r, "13-004"), Outcome::NotChecked);
    assert!(failed(&r).is_empty(), "{:?}", failed(&r));
    objs[14] = "[15 0 R]".into();
    assert_eq!(outcome(&verified(&objs), "13-004"), Outcome::NotChecked);
}

#[test]
fn an_annotation_whose_tag_was_not_found_in_a_cut_tree_is_undecided() {
    let mut objs = ua();
    objs[DOCUMENT] = objs[DOCUMENT].replace("<< /S /Link /Pg 3 0 R /K << /Type /OBJR /Obj 10 0 R >> >>", "<< /S /P /K 15 0 R >>");
    objs.push("[]".into());
    assert_eq!(failed(&verified(&objs)), ids(&["28-011"]), "the whole tree was read");
    objs[14] = "[15 0 R]".into();
    let r = verified(&objs);
    assert!(failed(&r).is_empty(), "{:?}", failed(&r));
    assert_eq!(outcome(&r, "28-011"), Outcome::NotChecked);
    // What the tag has no part in still fails.
    objs[LINK] = objs[LINK].replace("/Contents (Our website)", "");
    assert_eq!(failed(&verified(&objs)), ids(&["28-012"]));
}

#[test]
fn an_attachments_file_is_checked_when_its_tag_may_be_unread() {
    let attached = |uf: &str| {
        let annotation = format!(
            "<< /Type /Annot /Subtype /FileAttachment /Rect [20 90 40 110] /Contents (x) /FS << /Type /Filespec /F (a.csv) {uf} /EF << /F 14 0 R >> >> >>"
        );
        let mut objs = with_annotation(&annotation, "<< /S /P /K 16 0 R >>");
        objs.push("[16 0 R]".into());
        verified(&objs)
    };
    assert_eq!(outcome(&attached(""), "28-016"), Outcome::Failed);
    let named = attached("/UF (a.csv)");
    assert_eq!(outcome(&named, "28-016"), Outcome::Passed);
    assert_eq!(outcome(&named, "28-011"), Outcome::NotChecked);
}

#[test]
fn a_printers_mark_in_a_cut_tree_is_undecided() {
    let mark = |kids: &str| {
        let mut objs = with_annotation("<< /Type /Annot /Subtype /PrinterMark /Rect [20 90 40 110] >>", "<< /S /P /K 16 0 R >>");
        objs.push(kids.into());
        outcome(&verified(&objs), "28-017")
    };
    assert_eq!(mark("[]"), Outcome::Passed);
    assert_eq!(mark("[16 0 R]"), Outcome::NotChecked);
    assert_eq!(mark("<< /Type /OBJR /Obj 15 0 R >>"), Outcome::Failed);
}

#[test]
fn elements_of_one_type_share_its_name() {
    #[derive(Default)]
    struct Types(Vec<std::sync::Arc<Vec<u8>>>);
    impl structure::Visitor for Types {
        fn enter(&mut self, _: &[structure::Frame], e: &structure::Frame) {
            self.0.push(e.ty.clone());
        }
        fn exit(&mut self, _: &[structure::Frame], _: &structure::Frame) {}
    }
    let mut objs = ua();
    let long = "x".repeat(1000);
    objs[TREE_ROOT] = format!("<< /Type /StructTreeRoot /K [<< /S /A >> << /S /A >>] /RoleMap << /A /{long} >> >>");
    let doc = pdf(&objs, "/Info 8 0 R");
    let mut types = Types::default();
    assert!(structure::walk_with(&doc, &[], &mut types, structure::is_standard));
    let [a, b] = types.0.as_slice() else { panic!("{:?}", types.0.len()) };
    assert_eq!(a.as_slice(), long.as_bytes());
    assert!(std::sync::Arc::ptr_eq(a, b));
    assert_eq!(structure::pdf_name(a).len(), 256);
}

#[test]
fn an_element_under_two_parents_is_not_a_pass() {
    // An element in a second place is read in the first only: what it breaks there isn't known.
    let with = |first: &str, second: &str, object: &str| {
        let mut objs = ua();
        add_kid(&mut objs, &format!("<< /S /P /K {first} >> << /S /P /K {second} >>"));
        objs.push(object.into());
        verified(&objs)
    };
    assert_eq!(outcome(&with("15 0 R", "15 0 R", "<< /S /Span >>"), "09-004"), Outcome::NotChecked);
    assert_eq!(outcome(&with("15 0 R", "<< /S /Span >>", "<< /S /Span >>"), "09-004"), Outcome::Passed);
    // Kids of a dictionary without a type are not read.
    assert_eq!(outcome(&with("<< /K 7 >>", "[]", "null"), "01-005"), Outcome::NotChecked);
    // The same goes for a content item.
    assert_eq!(outcome(&with("15 0 R", "15 0 R", "<< /Type /MCR /MCID 3 >>"), "01-005"), Outcome::NotChecked);
    assert_eq!(outcome(&with("15 0 R", "[]", "<< /Type /MCR /MCID 3 >>"), "01-005"), Outcome::Passed);
}

#[test]
fn a_page_entry_that_names_no_page_leaves_the_page_unknown() {
    let figure = |entries: &str| {
        let mut objs = ua();
        objs[DOCUMENT] = objs[DOCUMENT].replace(FIGURE, &format!("<< /S /Figure /Alt (x) {entries} >>"));
        outcome(&verified(&objs), "01-005")
    };
    assert_eq!(figure("/K << /Type /MCR /MCID 1 >>"), Outcome::Passed, "the Document's page");
    assert_eq!(figure("/K << /Type /MCR /Pg 3 0 R /MCID 1 >>"), Outcome::Passed);
    for pg in ["99 0 R", "9 0 R", "(3)"] {
        assert_eq!(figure(&format!("/K << /Type /MCR /Pg {pg} /MCID 1 >>")), Outcome::NotChecked, "{pg}");
        assert_eq!(figure(&format!("/Pg {pg} /K 1")), Outcome::NotChecked, "{pg}");
    }
}

#[test]
fn content_on_a_page_its_tag_does_not_name_is_undecided() {
    // No element names a page for marked content 1.
    let mut objs = ua();
    objs[DOCUMENT] = objs[DOCUMENT].replace("<< /S /Document /Pg 3 0 R", "<< /S /Document").replace(FIGURE, "<< /S /Figure /Alt (x) /K 1 >>");
    let r = verified(&objs);
    assert_eq!(outcome(&r, "01-005"), Outcome::NotChecked, "{:?}", messages(&r, "01-005"));
    // Marked content nothing holds fails, whatever else is undecided.
    objs[DOCUMENT] = objs[DOCUMENT].replace("/S /TD /K 3", "/S /TD");
    assert_eq!(messages(&verified(&objs), "01-005"), ["Page 1: marked content 3 (MCID) isn't in the structure tree"]);
    // With the page named, it passes.
    assert_eq!(outcome(&verified(&ua()), "01-005"), Outcome::Passed);
}

#[test]
fn a_reference_to_the_pages_own_content_stream_is_the_pages_content() {
    let mut objs = ua();
    let figure = |entries: &str| format!("<< /S /Figure /Alt (x) /K << /Type /MCR {entries} /MCID 1 >> >>");
    let held = |entries: &str, objs: &[String]| {
        let mut objs = objs.to_vec();
        objs[DOCUMENT] = objs[DOCUMENT].replace(FIGURE, &figure(entries));
        verified(&objs)
    };
    assert!(failed(&held("/Stm 4 0 R", &objs)).is_empty(), "the page comes from the Document");
    assert!(failed(&held("/Pg 3 0 R /Stm 4 0 R", &objs)).is_empty());
    assert_eq!(outcome(&held("/Stm 4 0 R", &objs), "01-005"), Outcome::Passed);
    // Another stream's marked content 1 isn't the page's.
    assert_eq!(failed(&held("/Stm 14 0 R", &objs)), ids(&["01-005"]));
    // With no page named, a page's content stream leaves it open.
    objs[DOCUMENT] = objs[DOCUMENT].replace("<< /S /Document /Pg 3 0 R", "<< /S /Document");
    assert_eq!(outcome(&held("/Stm 4 0 R", &objs), "01-005"), Outcome::NotChecked);
}

#[test]
fn a_circle_through_a_standard_type_is_circular() {
    let mut objs = ua();
    let map = |entries: &str| format!("<< /Type /StructTreeRoot /K 7 0 R /RoleMap << {entries} >> >>");
    objs[TREE_ROOT] = map("/P /Custom /Custom /P /Lead /Custom");
    let r = verified(&objs);
    assert_eq!(failed(&r), ids(&["02-003", "02-004"]), "Custom and Lead do reach P");
    let mut circles = messages(&r, "02-003");
    circles.sort();
    assert_eq!(circles, ["Role map entry Custom leads round in a circle", "Role map entry P leads round in a circle"]);
    // A remapped standard type that leads nowhere again is no circle.
    objs[TREE_ROOT] = map("/P /H1 /Custom /P");
    assert_eq!(failed(&verified(&objs)), ids(&["02-004"]));
    objs[TREE_ROOT] = map("/Custom /P");
    assert!(failed(&verified(&objs)).is_empty());
}

#[test]
fn a_role_map_entry_no_element_uses_must_reach_a_standard_type() {
    let mut objs = ua();
    objs[TREE_ROOT] = "<< /Type /StructTreeRoot /K 7 0 R /RoleMap << /Unused /Nowhere /Fine /P >> >>".into();
    assert_eq!(messages(&verified(&objs), "02-001"), ["Structure type Unused doesn't map to a standard type"]);
}

#[test]
fn an_irregular_table_is_allowed() {
    let mut objs = ua();
    let row = "<< /S /TR /K [ << /S /TD /K 3 >>";
    objs[DOCUMENT] = objs[DOCUMENT].replace(row, &format!("{row} << /S /TD >>"));
    let r = verified(&objs);
    assert!(failed(&r).is_empty(), "{:?}", messages(&r, "09-004"));
    // A kid no row may hold still fails.
    objs[DOCUMENT] = objs[DOCUMENT].replace("<< /S /TD >>", "<< /S /P >>");
    assert_eq!(failed(&verified(&objs)), ids(&["09-004"]));
}

#[test]
fn a_formula_needs_an_alt_of_its_own() {
    let formula = |kid: &str| {
        let mut objs = ua();
        add_kid(&mut objs, kid);
        failed(&verified(&objs))
    };
    assert!(formula("<< /S /Formula /Alt (x squared) >>").is_empty());
    assert_eq!(formula("<< /S /Formula >>"), ids(&["17-002"]));
    assert_eq!(formula("<< /S /Formula /ActualText (x2) >>"), ids(&["17-002"]), "actual text isn't Alt");
    assert_eq!(formula("<< /S /Sect /Alt (Maths) /K << /S /Formula >> >>"), ids(&["17-002"]), "an ancestor's Alt isn't its own");
}

#[test]
fn types_are_read_by_the_standard_of_the_part_checked() {
    // Title is standard in PDF 2.0 only: in PDF/UA-1 the role map says what it is.
    let mut objs = ua();
    objs[TREE_ROOT] = "<< /Type /StructTreeRoot /K 7 0 R /RoleMap << /Title /TR /Cell /TD >> >>".into();
    objs[DOCUMENT] = objs[DOCUMENT].replace("<< /S /TR /K [ << /S /TD /K 3 >> ] >>", "<< /S /Title /K [ << /S /Cell /K 3 >> ] >>");
    assert!(failed(&verified(&objs)).is_empty(), "a Title that is a TR may hold a TD");
    // A Title mapped to Figure is a Figure in PDF/UA-1 only.
    let mut objs = ua();
    objs[TREE_ROOT] = "<< /Type /StructTreeRoot /K 7 0 R /RoleMap << /Title /Figure >> >>".into();
    objs[DOCUMENT] = objs[DOCUMENT].replace(FIGURE, "<< /S /Title /Pg 3 0 R /K 1 >>");
    assert_eq!(failed(&verified(&objs)), ids(&["13-004"]));
    let ua2 = |objs: &[String]| failed(&verify(&pdf(objs, "/Info 8 0 R"), Part::Ua2)).contains("13-004");
    assert!(!ua2(&objs), "PDF 2.0's own Title needs no alternate text");
    objs[DOCUMENT] = objs[DOCUMENT].replace("/S /Title", "/S /Figure");
    assert!(ua2(&objs), "a Figure does");
}

#[test]
fn a_role_chain_of_any_length_is_followed() {
    let mut objs = ua();
    let chain = |last: &str| {
        let map = (0..1000).map(|i| format!("/T{i} /T{}", i + 1)).collect::<Vec<_>>().join(" ");
        format!("<< /Type /StructTreeRoot /K 7 0 R /RoleMap << {map} /T1000 /{last} >> >>")
    };
    objs[DOCUMENT] = objs[DOCUMENT].replace(FIGURE, "<< /S /T0 /Pg 3 0 R /K 1 >>");
    objs[TREE_ROOT] = chain("Figure");
    assert_eq!(failed(&verified(&objs)), ids(&["13-004"]));
    objs[TREE_ROOT] = chain("P");
    assert!(failed(&verified(&objs)).is_empty());
}

#[test]
fn metadata_that_cannot_be_read_is_undecided() {
    let mut objs = ua();
    objs[CATALOG] = objs[CATALOG].replace("/Lang (en-US) ", "");
    for broken in [metadata(&XMP_UA1.replace("</rdf:RDF>", "")), "<< /Filter /NoSuchFilter /Length 4 >>\nstream\nzzzz\nendstream".into()] {
        objs[METADATA] = broken;
        let r = verified(&objs);
        for id in ["06-002", "06-003", "11-006"] {
            assert_eq!(outcome(&r, id), Outcome::NotChecked, "{id}");
        }
        assert_eq!(outcome(&r, "06-001"), Outcome::Passed, "there is a metadata stream");
        assert_eq!(r.declared, None);
    }
}

#[test]
fn an_xfa_form_that_cannot_be_read_is_undecided() {
    let xfa = |entry: &str, body: &str| {
        let mut objs = ua();
        objs[CATALOG] = objs[CATALOG].replace("/Metadata 9 0 R", &format!("/Metadata 9 0 R /AcroForm << /Fields [] /XFA {entry} >>"));
        objs.push(stream(body));
        outcome(&verified(&objs), "25-001")
    };
    let config = |value: &str| format!("<config><acrobat><acrobat7><dynamicRender>{value}</dynamicRender></acrobat7></acrobat></config>");
    assert_eq!(xfa("[(template) 14 0 R (config) 15 0 R]", &config("required")), Outcome::Failed);
    assert_eq!(xfa("[(template) 14 0 R (config) 15 0 R]", &config("forbidden")), Outcome::Passed);
    assert_eq!(xfa("[(template) 14 0 R]", ""), Outcome::Passed, "no configuration asks for nothing");
    assert_eq!(xfa("15 0 R", &format!("<xdp>{}</xdp>", config("required"))), Outcome::Failed);
    assert_eq!(xfa("15 0 R", "<config><acrobat>"), Outcome::NotChecked);
    assert_eq!(xfa("[(config)]", ""), Outcome::NotChecked);
    assert_eq!(xfa("[(config) 42]", ""), Outcome::NotChecked);
    assert_eq!(xfa("[(config) 15 0 R (config) 15 0 R]", &config("forbidden")), Outcome::Passed);
    assert_eq!(xfa("[(config) 14 0 R (config) 15 0 R]", &config("required")), Outcome::Failed, "after a packet that can't be read");
    let mut objs = ua();
    objs[CATALOG] = objs[CATALOG].replace("/Metadata 9 0 R", "/Metadata 9 0 R /AcroForm 42");
    assert_eq!(outcome(&verified(&objs), "25-001"), Outcome::NotChecked, "a form that isn't a dictionary");
}

#[test]
fn xfa_packets_share_one_reading_budget() {
    // Each packet fits on its own, both together don't. One named many times is read once.
    let config = format!("<config><!--{}--></config>", " ".repeat(17 << 20));
    let xfa = |entry: &str| {
        let mut objs = ua();
        objs[CATALOG] = objs[CATALOG].replace("/Metadata 9 0 R", &format!("/Metadata 9 0 R /AcroForm << /Fields [] /XFA {entry} >>"));
        objs.extend([stream(&config), stream(&config)]);
        outcome(&verified(&objs), "25-001")
    };
    assert_eq!(xfa("[(config) 15 0 R (config) 16 0 R]"), Outcome::NotChecked);
    assert_eq!(xfa(&format!("[{}]", "(config) 15 0 R ".repeat(50))), Outcome::Passed);
}

#[test]
fn a_malformed_rectangle_is_not_known_to_be_off_the_page() {
    let mut objs = ua();
    objs[PAGE] = objs[PAGE].replace("/Annots [10 0 R 11 0 R]", "/Annots [10 0 R 11 0 R 15 0 R]");
    objs.push("<< /Type /Annot /Subtype /Text /Rect [999 999 1000 1000 (junk)] /F 4 >>".into());
    assert!(failed(&verified(&objs)).contains("28-002"), "an untagged note with a malformed rectangle may be shown");
    objs[14] = "<< /Type /Annot /Subtype /Text /Rect [999 999 1000 1000] /F 4 >>".into();
    assert!(!failed(&verified(&objs)).contains("28-002"), "a well-formed rectangle off the page shows nothing");
}

#[test]
fn past_the_note_id_cap_a_repeat_is_undecided_not_a_pass() {
    let cap = super::checks::MAX_KEPT;
    let notes: String = (0..=cap).map(|i| format!("<< /S /Note /ID (n{i}) >> ")).collect();
    let mut objs = ua();
    add_kid(&mut objs, &format!("{notes} << /S /Note /ID (n{cap}) >>"));
    let r = verified(&objs);
    assert_eq!(outcome(&r, "19-004"), Outcome::NotChecked);
    // An id that was kept is still found a repeat.
    add_kid(&mut objs, "<< /S /Note /ID (n0) >>");
    assert_eq!(outcome(&verified(&objs), "19-004"), Outcome::Failed);
}

#[test]
fn past_the_type_cap_the_role_map_is_undecided_not_a_pass() {
    let cap = super::checks::MAX_KEPT;
    let mapped: String = (0..cap).map(|i| format!("/A{i} /P ")).collect();
    let kids: String = (0..cap).map(|i| format!("<< /S /A{i} >> ")).collect();
    let mut objs = ua();
    objs[TREE_ROOT] = format!("<< /Type /StructTreeRoot /K 7 0 R /RoleMap << {mapped} >> >>");
    add_kid(&mut objs, &format!("{kids} << /S /Unmapped >>"));
    let r = verified(&objs);
    assert_eq!(outcome(&r, "02-001"), Outcome::NotChecked);
    assert!(failed(&r).is_empty(), "{:?}", failed(&r));
}

#[test]
fn text_the_tags_do_not_hold_needs_its_own_language() {
    let mut objs = ua();
    objs[CATALOG] = objs[CATALOG].replace("/Lang (en-US) ", "");
    objs[DOCUMENT] = objs[DOCUMENT].replacen("<< /S /Document", "<< /S /Document /Lang (en)", 1);
    assert!(!failed(&verified(&objs)).contains("11-001"));
    // Text outside marked content.
    objs[CONTENT] = stream(&format!("{PAGE_OPS} BT /F1 12 Tf 20 20 Td (loose) Tj ET"));
    let r = verified(&objs);
    assert_eq!(messages(&r, "11-001"), ["Some text outside the structure tree has no language (Lang)"]);
    // Marked content no element holds.
    objs[CONTENT] = stream(&format!("{PAGE_OPS} /P << /MCID 9 >> BDC BT /F1 12 Tf 20 20 Td (lost) Tj ET EMC"));
    assert_eq!(messages(&verified(&objs), "11-001"), ["Some text outside the structure tree has no language (Lang)"]);
    // A language of its own covers it.
    objs[CONTENT] = stream(&format!("{PAGE_OPS} /Span << /Lang (en) >> BDC BT /F1 12 Tf 20 20 Td (ok) Tj ET EMC"));
    assert!(!failed(&verified(&objs)).contains("11-001"));
}

#[test]
fn a_table_not_read_whole_is_not_failed_for_headers_it_may_hold() {
    // The first table's second row reaches its cell through a chain of 300 sections, past the depth read.
    let cut = "<< /S /Table /K [ << /S /TR /K [ << /S /TH /K 2 >> ] >> << /S /TR /K [ 15 0 R ] >> ] >>";
    let whole = "<< /S /Table /K [ << /S /TR /K [ << /S /TH /K 2 >> ] >> ] >>";
    let build = |kids: &str| {
        let mut objs = with_kids(&format!("<< /S /H1 /K 0 >> << /S /Figure /Alt (x) /K 1 >> {kids}"));
        for i in 0..300 {
            objs.push(format!("<< /S /Sect /K [{} 0 R] >>", 16 + i));
        }
        objs.push("<< /S /TD /K 3 /A << /O /Table /Headers [(h1)] >> >>".into());
        objs
    };
    let r = verified(&build(cut));
    assert_eq!(outcome(&r, "15-003"), Outcome::NotChecked);
    let r = verified(&build(&format!("{cut} {whole}")));
    assert_eq!(outcome(&r, "15-003"), Outcome::Failed);
    assert_eq!(messages(&r, "15-003").len(), 1, "only the table read whole is failed");
}

#[test]
fn an_entry_set_to_null_is_no_entry() {
    let table = |th: &str, td: &str| {
        with_kids(&format!(
            "<< /S /H1 /K 0 >> << /S /Figure /Alt (x) /K 1 >> << /S /Table /K [ << /S /TR /K [ << /S /TH {th} /K 2 >> ] >> \
             << /S /TR /K [ << /S /TD {td} /K 3 >> ] >> ] >> \
             << /S /Link /K << /Type /OBJR /Obj 10 0 R >> >> << /S /Form /K << /Type /OBJR /Obj 11 0 R >> >>"
        ))
    };
    assert_eq!(failed(&verified(&table("/A << /O /Table /Scope null >>", ""))), ids(&["15-003"]));
    assert_eq!(failed(&verified(&table("", "/A << /O /Table /Headers null >>"))), ids(&["15-003"]));
    assert_eq!(failed(&verified(&table("", "/A << /O /Table /Headers [] >>"))), ids(&["15-003"]));
    // A font program that is no stream embeds nothing.
    let mut objs = ua();
    objs[12] = objs[12].replace("/FontFile2 14 0 R", "/FontFile2 null");
    assert_eq!(failed(&verified(&objs)), ids(&["31-009"]));
    objs[12] = ua()[12].replace("/FontFile2 14 0 R", "/FontFile2 << /Length 0 >>");
    assert_eq!(failed(&verified(&objs)), ids(&["31-009"]));
    // A null Ref makes no reference XObject.
    let mut objs = ua();
    objs.push("<< /Type /XObject /Subtype /Form /BBox [0 0 1 1] /Ref null /Length 0 >>\nstream\n\nendstream".into());
    assert!(failed(&verified(&objs)).is_empty());
    // A null First makes no bookmarks.
    let mut objs = ua();
    objs[CATALOG] = objs[CATALOG].replace("/Lang (en-US) ", "/Outlines << /First null >> ");
    assert!(!failed(&verified(&objs)).contains("11-003"));
    // A null EF makes no embedded file to name.
    let mut objs = ua();
    objs[PAGE] = objs[PAGE].replace("/Annots [10 0 R 11 0 R]", "/Annots [10 0 R 11 0 R 15 0 R]");
    add_kid(&mut objs, "<< /S /Annot /Pg 3 0 R /K << /Type /OBJR /Obj 15 0 R >> >>");
    objs.push("<< /Type /Annot /Subtype /FileAttachment /Rect [20 90 40 110] /Contents (x) /StructParent 3 /FS << /Type /Filespec /F (a.txt) /EF null >> >>".into());
    assert!(!failed(&verified(&objs)).contains("28-016"));
}

#[test]
fn attribute_dictionaries_past_the_cap_leave_a_table_undecided() {
    let dicts = "<< /O /List >> ".repeat(70);
    let build = |cell: &str| {
        with_kids(&format!(
            "<< /S /H1 /K 0 >> << /S /Figure /Alt (x) /K 1 >> << /S /Table /K [ << /S /TR /K [ << /S /TH /K 2 >> ] >> \
             << /S /TR /K [ << /S /TD {cell} /K 3 >> ] >> ] >>"
        ))
    };
    let r = verified(&build(&format!("/A [ {dicts} << /O /Table /Headers [(h1)] >> ]")));
    assert_eq!(outcome(&r, "15-003"), Outcome::NotChecked);
    // Read whole, the same table is failed.
    let r = verified(&build("/A [ << /O /List >> ]"));
    assert_eq!(outcome(&r, "15-003"), Outcome::Failed);
}

#[test]
fn a_scope_that_is_no_scope_does_not_make_a_header() {
    let r = verified(&with_kids(
        "<< /S /H1 /K 0 >> << /S /Figure /Alt (x) /K 1 >> << /S /Table /K [ << /S /TR /K [ << /S /TH /A << /O /Table /Scope /Foo >> /K 2 >> ] >> \
         << /S /TR /K [ << /S /TD /K 3 >> ] >> ] >>",
    ));
    assert_eq!(outcome(&r, "15-003"), Outcome::Failed);
}

#[test]
fn null_marks_in_optional_content_and_printer_marks_are_no_marks() {
    let mut objs = ua();
    objs[CATALOG] = objs[CATALOG].replace(
        "/Metadata 9 0 R",
        "/Metadata 9 0 R /OCProperties << /OCGs [] /D << /Name (View) /AS null >> /Configs [ << /Name (Print) /AS null >> ] >>",
    );
    assert!(!failed(&verified(&objs)).contains("20-003"));
    let mut objs = with_annotation("<< /Type /Annot /Subtype /PrinterMark /Rect [20 90 40 110] /StructParent null >>", "<< /S /P /K 16 0 R >>");
    objs.push("[]".into());
    assert_eq!(outcome(&verified(&objs), "28-017"), Outcome::Passed);
}

#[test]
fn text_an_element_may_hold_on_another_page_leaves_its_language_undecided() {
    let mut objs = ua();
    objs[CATALOG] = objs[CATALOG].replace("/Lang (en-US) ", "");
    objs[DOCUMENT] = objs[DOCUMENT].replacen("<< /S /Document", "<< /S /Document /Lang (en)", 1);
    objs[CONTENT] = stream(&format!("{PAGE_OPS} /P << /MCID 9 >> BDC BT /F1 12 Tf 20 20 Td (maybe) Tj ET EMC"));
    add_kid(&mut objs, "<< /S /P /Pg 99 0 R /K 9 >>");
    let r = verified(&objs);
    assert_eq!(outcome(&r, "11-001"), Outcome::NotChecked);
}

#[test]
fn a_font_an_appearance_may_draw_with_is_not_a_pass() {
    let with = |extra: &str| {
        let mut objs = ua();
        objs[LINK] = objs[LINK].replacen("<<", &format!("<< {extra}"), 1);
        outcome(&verified(&objs), "31-009")
    };
    assert_eq!(with(""), Outcome::Passed);
    assert_eq!(with("/AP << /N 12 0 R >>"), Outcome::NotChecked);
    // An annotation that isn't shown draws nothing.
    assert_eq!(with("/F 2 /AP << /N 12 0 R >>"), Outcome::Passed);
}
