//! Numbered headings past H6, which only the PDF 2.0 standard structure namespace has.

use super::*;

/// The PDF 2.0 standard structure namespace, as a namespace dictionary.
const PDF_2_0: &str = "<< /Type /Namespace /NS (http://iso.org/pdf2/ssn) >>";

/// A one-page tagged document that declares PDF 2.0 and lists `namespaces` (objects 6 on) at its
/// tree root, with `role_map` as the root's role map. Its Document element holds `elements`
/// (the objects after the namespaces), in order.
fn tagged(namespaces: &[&str], role_map: &str, elements: &[String]) -> Document {
    let first = 6 + namespaces.len();
    let listed: String = (0..namespaces.len()).map(|i| format!("{} 0 R ", 6 + i)).collect();
    let kids: String = (0..elements.len()).map(|i| format!("{} 0 R ", first + i)).collect();
    let mut objects = vec![
        "<< /Type /Catalog /Version /2.0 /Pages 2 0 R /MarkInfo << /Marked true >> /StructTreeRoot 4 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] >>".to_string(),
        format!("<< /Type /StructTreeRoot /K 5 0 R /Namespaces [{listed}] /RoleMap << {role_map} >> >>"),
        format!("<< /Type /StructElem /S /Document /P 4 0 R /K [{kids}] >>"),
    ];
    objects.extend(namespaces.iter().map(|n| n.to_string()));
    objects.extend(elements.iter().cloned());
    pdf(&objects, "")
}

/// A structure element of type `ty` titled `title`, with `extra` entries (its `/NS`, say).
fn element(ty: &str, title: &str, extra: &str) -> String {
    format!("<< /Type /StructElem /S /{ty} /P 5 0 R /Pg 3 0 R /ActualText ({title}) {extra} >>")
}

fn levels(doc: &Document) -> Vec<(u8, String)> {
    headings(doc).into_iter().map(|h| (h.level, h.title)).collect()
}

fn found(levels: &[(u8, &str)]) -> Vec<(u8, String)> {
    levels.iter().map(|(level, title)| (*level, title.to_string())).collect()
}

#[test]
fn numbered_headings_past_h6_are_headings_in_the_pdf_2_0_namespace() {
    let elements: Vec<String> = (1..=10).map(|n| element(&format!("H{n}"), &format!("Level {n}"), "/NS 6 0 R")).collect();
    let expected: Vec<(u8, String)> = (1..=10).map(|n| (n, format!("Level {n}"))).collect();
    let (all, cut) = headings_with_truncation(&tagged(&[PDF_2_0], "", &elements));
    assert_eq!(all.iter().map(|h| (h.level, h.title.clone())).collect::<Vec<_>>(), expected);
    assert!(!cut, "nothing was left out");
    // Each keeps the element it stands for, which a bookmark's /SE names.
    assert_eq!(all[6].obj, ref_(13));
}

/// An element is in the PDF 2.0 namespace only by its own `/NS`: not because the file declares
/// PDF 2.0, nor because the tree root lists that namespace.
#[test]
fn h7_is_a_heading_only_on_an_element_in_the_pdf_2_0_namespace() {
    let namespaces = [PDF_2_0, "<< /Type /Namespace /NS (http://iso.org/pdf/ssn) >>", "<< /Type /Namespace /NS (https://example.com/ns) >>"];
    let elements = [
        element("H7", "No namespace", ""),
        element("H7", "PDF 1.7 namespace", "/NS 7 0 R"),
        element("H7", "Another namespace", "/NS 8 0 R"),
        element("H7", "PDF 2.0 namespace", "/NS 6 0 R"),
        element("H3", "No namespace, H3", ""),
    ];
    assert_eq!(levels(&tagged(&namespaces, "", &elements)), found(&[(7, "PDF 2.0 namespace"), (3, "No namespace, H3")]));
}

/// The tree root's role map maps the types of the default namespace, where H8 is not a standard
/// type and may be mapped. In the PDF 2.0 namespace H8 is a standard type the map does not touch.
#[test]
fn the_root_role_map_maps_a_numbered_type_in_the_default_namespace_only() {
    let elements = [element("H8", "Mapped to H2", ""), element("H8", "Level 8", "/NS 6 0 R")];
    assert_eq!(levels(&tagged(&[PDF_2_0], "/H8 /H2", &elements)), found(&[(2, "Mapped to H2"), (8, "Level 8")]));
}

#[test]
fn a_malformed_heading_number_is_not_a_heading() {
    // `#20` is a space and `#D9#A1` an Arabic-Indic digit one, both inside the name.
    let malformed = ["H0", "H07", "H+7", "H-7", "H7a", "H7.0", "H#207", "H#D9#A1", "h7", "H7#00"];
    let mut elements: Vec<String> = malformed.iter().map(|ty| element(ty, "Malformed", "/NS 6 0 R")).collect();
    elements.push(element("H7", "Level 7", "/NS 6 0 R"));
    let (all, cut) = headings_with_truncation(&tagged(&[PDF_2_0], "", &elements));
    assert_eq!(all.into_iter().map(|h| (h.level, h.title)).collect::<Vec<_>>(), found(&[(7, "Level 7")]));
    assert!(!cut, "a name that is not a heading type is not a heading left out");
}

/// A level is kept as written or the heading is left out and reported: H256 is never made H255
/// or H0, where it would nest under the wrong bookmark.
#[test]
fn a_heading_numbered_past_the_deepest_level_is_left_out_and_reported() {
    let around = |too_deep: &[String]| {
        let mut elements = vec![element("H255", "Deepest", "/NS 6 0 R")];
        elements.extend(too_deep.iter().map(|ty| element(ty, "Too deep", "/NS 6 0 R")));
        elements.push(element("H2", "After", "/NS 6 0 R"));
        let (all, cut) = headings_with_truncation(&tagged(&[PDF_2_0], "", &elements));
        (all.into_iter().map(|h| (h.level, h.title)).collect::<Vec<_>>(), cut)
    };
    let kept = found(&[(255, "Deepest"), (2, "After")]);
    assert_eq!(around(&[]), (kept.clone(), false));
    // One past the limit, one past every 64-bit integer, and a number of 5000 digits.
    for too_deep in ["H256".to_string(), "H99999999999999999999".to_string(), format!("H{}", "9".repeat(5000))] {
        assert_eq!(around(std::slice::from_ref(&too_deep)), (kept.clone(), true), "{}", &too_deep[..4]);
    }
}

/// A heading that is left out for its number is not read first: the headings after it keep the
/// whole title allowance. Sixty-four H256 that name one large string would otherwise use it up,
/// and the H1 that names the same string would lose its title and its bookmark.
#[test]
fn a_heading_left_out_for_its_number_takes_none_of_the_title_allowance() {
    // Object 7, listed with the namespaces only so that it is in the file.
    let large = format!("({})", "a".repeat(512 << 10));
    let named = |ty: &str| format!("<< /Type /StructElem /S /{ty} /P 5 0 R /Pg 3 0 R /ActualText 7 0 R /NS 6 0 R >>");
    let mut elements: Vec<String> = (0..64).map(|_| named("H256")).collect();
    elements.push(named("H1"));
    let (all, cut) = headings_with_truncation(&tagged(&[PDF_2_0, &large], "", &elements));
    assert_eq!(all.iter().map(|h| h.level).collect::<Vec<_>>(), [1], "the heading after the ones left out lost its title");
    assert!(cut, "the headings left out were not reported");
}

/// A heading with no title or page is not a bookmark at any level, and nothing is missing without
/// it. One numbered past the deepest level is reported all the same: it is a heading the outline
/// can't hold, whatever else it lacks.
#[test]
fn a_heading_numbered_past_the_deepest_level_is_reported_without_a_title_or_a_page() {
    let bare = |ty: &str| [format!("<< /Type /StructElem /S /{ty} /P 5 0 R /NS 6 0 R >>")];
    assert_eq!(headings_with_truncation(&tagged(&[PDF_2_0], "", &bare("H255"))), (Vec::new(), false));
    assert_eq!(headings_with_truncation(&tagged(&[PDF_2_0], "", &bare("H256"))), (Vec::new(), true));
}

/// The namespace name is a text string: one written in UTF-16 names the same namespace. A
/// namespace dictionary written inline in the element, which should be a reference, is read too.
#[test]
fn the_pdf_2_0_namespace_is_known_by_its_name_however_it_is_written() {
    let utf16: String = "http://iso.org/pdf2/ssn".encode_utf16().map(|u| format!("{u:04X}")).collect();
    let namespace = format!("<< /Type /Namespace /NS <FEFF{utf16}> >>");
    let elements = [element("H7", "UTF-16 name", "/NS 6 0 R"), element("H8", "Inline namespace", &format!("/NS {PDF_2_0}"))];
    assert_eq!(levels(&tagged(&[&namespace], "", &elements)), found(&[(7, "UTF-16 name"), (8, "Inline namespace")]));
}

/// What `/NS` holds decides nothing unless it is a namespace dictionary with exactly that name.
#[test]
fn a_namespace_that_is_not_the_pdf_2_0_one_gives_no_deeper_headings() {
    let namespaces = [
        "<< /Type /Namespace /NS (http://iso.org/pdf2/ssn/) >>",       // 6: another name
        "<< /Type /Namespace /NS /http:#2F#2Fiso.org#2Fpdf2#2Fssn >>", // 7: a name object, not a string
        "<< /Type /Namespace >>",                                      // 8: no name
        "9 0 R",                                                       // 9: a reference to itself
        "[(http://iso.org/pdf2/ssn)]",                                 // 10: not a dictionary
        "<< /Type /Namespace /NS 9 0 R >>",                            // 11: its name is the circular reference
    ];
    let mut elements: Vec<String> = (6..=11).map(|n| element("H7", "Not PDF 2.0", &format!("/NS {n} 0 R"))).collect();
    elements.push(element("H7", "Missing object", "/NS 999 0 R"));
    elements.push(element("H7", "Not a reference", "/NS (http://iso.org/pdf2/ssn)"));
    // The element names itself as its namespace.
    elements.push(element("H7", "Itself", &format!("/NS {} 0 R", 12 + elements.len())));
    elements.push(element("H1", "Level 1", "/NS 6 0 R"));
    assert_eq!(levels(&tagged(&namespaces, "", &elements)), found(&[(1, "Level 1")]));
}
