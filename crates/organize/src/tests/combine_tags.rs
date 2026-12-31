//! Combine keeps the sources' structure trees (#7025).

use std::collections::HashSet;

use super::*;

/// A tagged page's content: its text as marked content `mcid`s.
fn tagged_body(text: &str, mcids: &[i64]) -> String {
    let mut s = String::new();
    for m in mcids {
        s.push_str(&format!("/P <</MCID {m}>> BDC BT /F1 12 Tf 20 20 Td ({text}) Tj ET EMC "));
    }
    format!("<< /Length {} >>\nstream\n{s}\nendstream", s.len())
}

/// A two-page tagged document: a heading (ID `h-<p>`) on its first page, a paragraph across
/// marked content 0 and 1 of its second, and a link on its first page tagged by an object
/// reference. Its role map sends `/Heading` to `heading_role`. `ua`: it claims PDF/UA-1.
fn doc_tagged(p: &str, lang: &str, heading_role: &str, ua: bool) -> Document {
    open(build(&tagged_objects(p, lang, heading_role, ua.then_some("pdfuaid:part=\"1\"")), "/Root 1 0 R /Info 17 0 R"))
}

/// [`doc_tagged`]'s objects (object `n` at `n - 1`), its XMP declaring `ua` (the `pdfuaid`
/// attributes), for a test to change before building.
fn tagged_objects(p: &str, lang: &str, heading_role: &str, ua: Option<&str>) -> Vec<String> {
    let xmp = format!(
        "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\
         <rdf:Description rdf:about=\"\" xmlns:pdfuaid=\"http://www.aiim.org/pdfua/ns/id/\" {}/></rdf:RDF></x:xmpmeta>",
        ua.unwrap_or_default()
    );
    let metadata = if ua.is_some() { " /Metadata 16 0 R" } else { "" };
    vec![
        format!("<< /Type /Catalog /Pages 2 0 R /StructTreeRoot 9 0 R /MarkInfo << /Marked true >> /Lang ({lang}){metadata} >>"), // 1
        "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 300 400] >>".into(),                                         // 2
        "<< /Type /Page /Parent 2 0 R /Contents 5 0 R /Resources << /Font << /F1 7 0 R >> >> /StructParents 0 /Annots [8 0 R] >>".into(), // 3
        "<< /Type /Page /Parent 2 0 R /Contents 6 0 R /Resources << /Font << /F1 7 0 R >> >> /StructParents 1 >>".into(),         // 4
        tagged_body(&format!("{p}1"), &[0]),                                                                                      // 5
        tagged_body(&format!("{p}2"), &[0, 1]),                                                                                   // 6
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into(),                                                          // 7
        "<< /Type /Annot /Subtype /Link /Rect [0 0 50 50] /StructParent 2 /A << /S /URI /URI (https://example.com/) >> >>".into(), // 8
        format!(
            "<< /Type /StructTreeRoot /K 10 0 R /ParentTree 14 0 R /ParentTreeNextKey 3 /RoleMap << /Heading /{heading_role} >> /IDTree 15 0 R >>"
        ), // 9
        "<< /Type /StructElem /S /Document /P 9 0 R /K [11 0 R 12 0 R 13 0 R] >>".into(),                                         // 10
        format!("<< /Type /StructElem /S /Heading /P 10 0 R /Pg 3 0 R /K 0 /ID (h-{p}) /Alt (Heading {p}) >>"),                   // 11
        "<< /Type /StructElem /S /P /P 10 0 R /Pg 4 0 R /K [0 << /Type /MCR /Pg 4 0 R /MCID 1 >>] >>".into(),                     // 12
        "<< /Type /StructElem /S /Link /P 10 0 R /Pg 3 0 R /K << /Type /OBJR /Obj 8 0 R >> >>".into(),                            // 13
        "<< /Nums [0 [11 0 R] 1 [12 0 R 12 0 R] 2 13 0 R] >>".into(),                                                             // 14
        format!("<< /Names [(h-{p}) 11 0 R] >>"),                                                                                 // 15
        format!("<< /Type /Metadata /Subtype /XML /Length {} >>\nstream\n{xmp}\nendstream", xmp.len()),                           // 16
        format!("<< /Title (Part {p}) >>"),                                                                                       // 17
    ]
}

/// The PDF/UA identification in `doc`'s XMP metadata, if any.
fn ua_claim(doc: &Document) -> Option<String> {
    pdfx_of(doc).xmp.filter(|x| x.contains("pdfuaid"))
}

/// The combined tree's top-level `Document` element.
fn document_element(doc: &Document) -> Dict {
    let root = tree_root(doc).expect("a structure tree");
    doc.resolve(root.get(b"K").unwrap()).as_dict().cloned().unwrap()
}

/// Every element of `doc`'s structure tree, depth first.
fn all_elements(doc: &Document) -> Vec<Dict> {
    let mut found = Vec::new();
    let mut stack = vec![document_element(doc)];
    while let Some(e) = stack.pop() {
        stack.extend(kids(doc, &e).into_iter().filter(|k| k.contains(b"S")));
        found.push(e);
    }
    found
}

fn tree_root(doc: &Document) -> Option<Dict> {
    catalog(doc).get(b"StructTreeRoot").map(|r| doc.resolve(r)).and_then(|r| r.as_dict().cloned())
}

/// The parent tree's entry for `key` (a flat `/Nums` array, as Combine writes it).
fn parent_entry(doc: &Document, key: i64) -> Object {
    let root = tree_root(doc).expect("a structure tree");
    let tree = doc.resolve(root.get(b"ParentTree").expect("a parent tree"));
    let nums = doc.resolve(tree.as_dict().unwrap().get(b"Nums").expect("/Nums"));
    let nums = nums.as_array().unwrap();
    let at = nums.chunks(2).position(|p| p[0].as_int() == Some(key)).unwrap_or_else(|| panic!("no parent-tree entry {key}"));
    nums[at * 2 + 1].clone()
}

/// The element that owns marked content `mcid` on page `page`, found as a reader does: the
/// page's `/StructParents`, then the parent tree.
fn owner_of_content(doc: &Document, page: usize, mcid: usize) -> Dict {
    let key = page_dict(doc, page).get(b"StructParents").and_then(Object::as_int).unwrap_or_else(|| panic!("page {page} has no /StructParents"));
    let entry = parent_entry(doc, key);
    let list = doc.resolve(&entry);
    let element = list.as_array().unwrap().get(mcid).cloned().unwrap_or_else(|| panic!("page {page}: no entry for MCID {mcid}"));
    doc.resolve(&element).as_dict().cloned().expect("an element")
}

/// The element that owns annotation `annot` of page `page`, through its `/StructParent`.
fn owner_of_annot(doc: &Document, page: usize, annot: usize) -> Dict {
    let key = annots(doc, page)[annot].get(b"StructParent").and_then(Object::as_int).expect("the annotation's /StructParent");
    doc.resolve(&parent_entry(doc, key)).as_dict().cloned().expect("an element")
}

fn text(d: &Dict, key: &[u8]) -> String {
    d.get(key).and_then(|v| v.as_string()).map(|s| s.to_text()).unwrap_or_default()
}

fn kids(doc: &Document, d: &Dict) -> Vec<Dict> {
    let k = d.get(b"K").map(|k| doc.resolve(k));
    let list = match k.as_deref() {
        Some(Object::Array(a)) => a.clone(),
        Some(other) => vec![other.clone()],
        None => Vec::new(),
    };
    list.iter().filter_map(|k| doc.resolve(k).as_dict().cloned()).collect()
}

#[test]
fn combine_keeps_each_sources_tags_with_their_own_parent_tree_entries() {
    // #7025: the combined file had no structure tree, so it was untagged.
    let (a, b) = (doc_tagged("A", "en-US", "H1", true), doc_tagged("B", "fr-FR", "H1", true));
    let out = full_roundtrip(&combine(&[("a", &a), ("b", &b)]).unwrap());
    assert_eq!(labels(&out), ["A1", "A2", "B1", "B2"]);
    let cat = catalog(&out);
    let marked = cat.get(b"MarkInfo").map(|m| out.resolve(m)).and_then(|m| m.as_dict().and_then(|d| d.get(b"Marked").cloned()));
    assert_eq!(marked, Some(Object::Bool(true)));
    assert_eq!(text(&cat, b"Lang"), "en-US", "the first source's language");

    // One Document element holding each source's tree, in order.
    let root = tree_root(&out).expect("a structure tree");
    let document = out.resolve(root.get(b"K").unwrap()).as_dict().cloned().unwrap();
    assert_eq!(document.name(b"S"), Some(&b"Document"[..]));
    let parts = kids(&out, &document);
    assert_eq!(parts.iter().map(|p| p.name(b"S").unwrap().to_vec()).collect::<Vec<_>>(), [b"Part".to_vec(), b"Part".to_vec()]);
    assert_eq!(text(&parts[0], b"Lang"), "", "the first source is in the document's language");
    assert_eq!(text(&parts[1], b"Lang"), "fr-FR", "the second keeps its own");

    // Each page's content and link lead to their own source's elements.
    let pages = pages(&out).unwrap();
    for (first, p) in [(0, "A"), (2, "B")] {
        let heading = owner_of_content(&out, first, 0);
        assert_eq!((heading.name(b"S"), text(&heading, b"ID")), (Some(&b"Heading"[..]), format!("h-{p}")));
        assert_eq!(text(&heading, b"Alt"), format!("Heading {p}"));
        assert_eq!(heading.get(b"Pg").and_then(Object::as_ref), Some(pages[first].obj));
        let para = owner_of_content(&out, first + 1, 1);
        assert_eq!(para.name(b"S"), Some(&b"P"[..]));
        assert_eq!(para.get(b"Pg").and_then(Object::as_ref), Some(pages[first + 1].obj));
        let link = owner_of_annot(&out, first, 0);
        assert_eq!(link.name(b"S"), Some(&b"Link"[..]));
        let objr = kids(&out, &link).pop().unwrap();
        assert_eq!(
            objr.get(b"Obj").and_then(Object::as_ref),
            page_dict(&out, first).get(b"Annots").and_then(|a| out.resolve(a).as_array().unwrap()[0].as_ref())
        );
    }
    let keys: Vec<i64> = (0..4).map(|i| page_dict(&out, i).get(b"StructParents").and_then(Object::as_int).unwrap()).collect();
    assert_eq!(keys.iter().collect::<HashSet<_>>().len(), 4, "no two pages share a key: {keys:?}");
    assert!(root.get(b"ParentTreeNextKey").and_then(Object::as_int).unwrap() > *keys.iter().max().unwrap());

    // The role maps merged; both IDs listed.
    let role_map = out.resolve(root.get(b"RoleMap").unwrap()).as_dict().cloned().unwrap();
    assert_eq!(role_map.name(b"Heading"), Some(&b"H1"[..]));
    let ids = out.resolve(root.get(b"IDTree").unwrap()).as_dict().cloned().unwrap();
    let names = ids.get(b"Names").unwrap().as_array().unwrap();
    assert_eq!(names.iter().filter_map(|n| n.as_string().map(|s| s.to_text())).collect::<Vec<_>>(), ["h-A", "h-B"]);

    // Every source claims PDF/UA-1 and came along whole: so does the result, with a title.
    let xmp = pdfx_of(&out).xmp.expect("XMP metadata");
    assert!(xmp.contains("<pdfuaid:part>1</pdfuaid:part>"), "{xmp}");
    assert_eq!(info(&out, "Title").as_deref(), Some("Part A"));
    assert_eq!(display_doc_title(&out), Some(Object::Bool(true)), "a viewer shows the title of a file that claims PDF/UA");
}

/// `/ViewerPreferences /DisplayDocTitle` of `doc`.
fn display_doc_title(doc: &Document) -> Option<Object> {
    let prefs = catalog(doc).get(b"ViewerPreferences").map(|p| doc.resolve(p))?;
    prefs.as_dict()?.get(b"DisplayDocTitle").cloned()
}

#[test]
fn combine_grouped_keeps_tags_too() {
    let (a, b) = (doc_tagged("A", "en-US", "H1", false), doc_tagged("B", "en-US", "H1", false));
    let runs: [Run<'_>; 3] = [(0, "a", &a, Some(&[0])), (1, "b", &b, None), (0, "a", &a, Some(&[1]))];
    let out = full_roundtrip(&combine_grouped(&runs).unwrap());
    assert_eq!(labels(&out), ["A1", "B1", "B2", "A2"]);
    assert_eq!(text(&owner_of_content(&out, 0, 0), b"ID"), "h-A");
    assert_eq!(text(&owner_of_content(&out, 1, 0), b"ID"), "h-B");
    assert_eq!(owner_of_content(&out, 3, 1).name(b"S"), Some(&b"P"[..]));
    assert!(pdfx_of(&out).xmp.is_none(), "no source claims PDF/UA");
}

#[test]
fn combine_with_an_untagged_source_tags_only_the_tagged_pages() {
    let a = doc_tagged("A", "en-US", "H1", true);
    let out = full_roundtrip(&combine(&[("a", &a), ("b", &doc_b())]).unwrap());
    assert_eq!(labels(&out), ["A1", "A2", "B1", "B2"]);
    assert_eq!(text(&owner_of_content(&out, 0, 0), b"ID"), "h-A");
    for untagged in [2, 3] {
        assert!(!page_dict(&out, untagged).contains(b"StructParents"), "page {untagged} stays untagged");
    }
    // Not every source claims PDF/UA (nor is tagged): the result claims none.
    assert!(pdfx_of(&out).xmp.is_none_or(|x| !x.contains("pdfuaid")));
}

#[test]
fn combine_of_some_pages_keeps_only_their_tags_and_no_pdfua_claim() {
    let a = doc_tagged("A", "en-US", "H1", true);
    let out = full_roundtrip(&combine_selected(&[("a", &a, Some(&[1])), ("b", &a, None)]).unwrap());
    assert_eq!(labels(&out), ["A2", "A1", "A2"]);
    assert_eq!(owner_of_content(&out, 0, 0).name(b"S"), Some(&b"P"[..]));
    let root = tree_root(&out).unwrap();
    let document = out.resolve(root.get(b"K").unwrap()).as_dict().cloned().unwrap();
    let parts = kids(&out, &document);
    // The first part holds only the paragraph: the heading and link were on the page left out.
    assert_eq!(kids(&out, &parts[0]).iter().map(|e| e.name(b"S").unwrap().to_vec()).collect::<Vec<_>>(), [b"P".to_vec()]);
    assert_eq!(kids(&out, &parts[1]).len(), 3);
    assert!(pdfx_of(&out).xmp.is_none_or(|x| !x.contains("pdfuaid")), "a part of a PDF/UA file is not claimed to be one");
}

#[test]
fn combine_of_untagged_sources_adds_no_tags() {
    // doc_a's third page has a stray /StructParents with no tree behind it.
    let out = full_roundtrip(&combine(&[("a", &doc_a()), ("b", &doc_b())]).unwrap());
    let cat = catalog(&out);
    assert!(!cat.contains(b"StructTreeRoot") && !cat.contains(b"MarkInfo") && !cat.contains(b"Lang"));
    for i in 0..5 {
        assert!(!page_dict(&out, i).contains(b"StructParents"));
    }
}

#[test]
fn combine_of_a_hostile_structure_tree_stays_bounded() {
    // A tree whose elements cycle (10 → 11 → 10, 12 lists itself), whose marked-content IDs are
    // negative or huge, whose kids are junk, and a chain of elements deeper than any real tree,
    // each with content of its own.
    const CHAIN: usize = 2000;
    let mut b: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R /StructTreeRoot 9 0 R /MarkInfo << /Marked true >> >>".into(), // 1
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 300 400] >>".into(),                    // 2
        "<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> /StructParents 0 >>".into(), // 3
        tagged_body("H1", &[0]),                                                                       // 4
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into(),                               // 5
        "null".into(),                                                                                 // 6
        "null".into(),                                                                                 // 7
        "null".into(),                                                                                 // 8
        "<< /Type /StructTreeRoot /K [10 0 R 12 0 R 13 0 R 9 0 R (junk) 99 0 R] /ParentTree 9 0 R /RoleMap 9 0 R >>".into(), // 9
        "<< /S /Sect /P 9 0 R /Pg 3 0 R /K [11 0 R 0 -5 99999999999 << /Type /MCR /MCID 7 /Pg 9 0 R >>] /A 9 0 R >>".into(), // 10
        "<< /S /P /P 10 0 R /Pg 3 0 R /K [10 0 R 0] >>".into(),                                        // 11
        "<< /S /Div /P 9 0 R /K [12 0 R << /Type /OBJR /Obj 1 0 R >>] >>".into(),                      // 12
        "<< /S /Div /P 9 0 R /Pg 3 0 R /K 14 0 R >>".into(),                                           // 13
    ];
    for i in 0..CHAIN {
        let n = 14 + i;
        let k = if i + 1 == CHAIN { "0".to_string() } else { format!("0 {} 0 R", n + 1) };
        b.push(format!("<< /S /Div /P {} 0 R /Pg 3 0 R /K [{k}] >>", n - 1));
    }
    // The first element of the chain (13) has content too.
    b[12] = "<< /S /Div /P 9 0 R /Pg 3 0 R /K [0 14 0 R] >>".into();
    let src = open(build(&b, "/Root 1 0 R"));
    let out = full_roundtrip(&combine(&[("x", &src), ("y", &doc_b())]).unwrap());
    assert_eq!(labels(&out), ["H1", "B1", "B2"]);
    let root = tree_root(&out).expect("what could be carried is");
    let document = out.resolve(root.get(b"K").unwrap()).as_dict().cloned().unwrap();
    // What is kept: the section once with its paragraph (the cycle back to it cut), and the part
    // of the chain within the depth limit. The self-listing element, the junk and the link to the
    // catalog are not.
    let roles: Vec<Vec<u8>> = all_elements(&out).iter().map(|e| e.name(b"S").unwrap().to_vec()).collect();
    let count = |role: &[u8]| roles.iter().filter(|r| r.as_slice() == role).count();
    assert_eq!((count(b"Document"), count(b"Sect"), count(b"P")), (1, 1, 1), "{roles:?}");
    assert_eq!(roles.len(), 3 + count(b"Div"), "nothing else is kept: {roles:?}");
    let parts = kids(&out, &document);
    assert_eq!(parts.iter().map(|p| p.name(b"S").unwrap().to_vec()).collect::<Vec<_>>(), [b"Sect".to_vec(), b"Div".to_vec()]);
    assert_eq!(kids(&out, &parts[0]).iter().map(|e| e.name(b"S").unwrap().to_vec()).collect::<Vec<_>>(), [b"P".to_vec()]);
    let owner = owner_of_content(&out, 0, 0);
    assert!(matches!(owner.name(b"S"), Some(b"Sect" | b"P" | b"Div")));
    // The chain is cut off well before its end, but not at its start: walking the copy down goes
    // deep and stays bounded.
    let mut depth = 0;
    let mut at = parts.get(1).cloned();
    while let Some(e) = at {
        depth += 1;
        assert!(depth <= 300, "the carried chain is bounded");
        at = kids(&out, &e).into_iter().find(|k| k.contains(b"S"));
    }
    assert!(depth > 100 && depth < CHAIN, "the chain is carried to the depth limit, not dropped: {depth}");
    assert_eq!(count(b"Div"), depth);
    // The parent tree's arrays are sized by real IDs, not by the huge one.
    let nums = out.resolve(out.resolve(root.get(b"ParentTree").unwrap()).as_dict().unwrap().get(b"Nums").unwrap());
    for entry in nums.as_array().unwrap().chunks(2) {
        assert!(out.resolve(&entry[1]).as_array().is_none_or(|a| a.len() < 16));
    }
}

#[test]
fn combine_with_a_page_listed_twice_claims_no_pdfua() {
    // Only a page's first copy is tagged: the second carries untagged content, so the result
    // can't claim PDF/UA, by the Combiner or by grouped runs.
    let a = doc_tagged("A", "en-US", "H1", true);
    let listed = full_roundtrip(&combine_selected(&[("a", &a, Some(&[0, 1, 0]))]).unwrap());
    let runs: [Run<'_>; 2] = [(0, "a", &a, Some(&[0])), (0, "a", &a, Some(&[1, 0]))];
    let grouped = full_roundtrip(&combine_grouped(&runs).unwrap());
    for out in [listed, grouped] {
        assert_eq!(labels(&out), ["A1", "A2", "A1"]);
        assert_eq!(text(&owner_of_content(&out, 0, 0), b"ID"), "h-A");
        assert_eq!(owner_of_content(&out, 1, 1).name(b"S"), Some(&b"P"[..]));
        assert!(!page_dict(&out, 2).contains(b"StructParents"), "the repeat is the untagged copy");
        assert_eq!(ua_claim(&out), None);
    }
    // Each page once, the claim stands.
    let once = full_roundtrip(&combine_selected(&[("a", &a, Some(&[0, 1]))]).unwrap());
    assert!(ua_claim(&once).is_some());
}

#[test]
fn combine_grouped_claims_pdfua_only_when_each_files_tags_follow_its_pages() {
    let (a, b) = (doc_tagged("A", "en-US", "H1", true), doc_tagged("B", "en-US", "H1", true));
    // B's pages come between A's. Keep both A1's heading and its link ahead of B (#11224).
    let split: [Run<'_>; 3] = [(0, "a", &a, Some(&[0])), (1, "b", &b, None), (0, "a", &a, Some(&[1]))];
    let out = full_roundtrip(&combine_grouped(&split).unwrap());
    assert_eq!(labels(&out), ["A1", "B1", "B2", "A2"]);
    let parts = kids(&out, &document_element(&out));
    let headings: Vec<String> = parts.iter().flat_map(|p| kids(&out, p)).filter(|k| k.contains(b"ID")).map(|k| text(&k, b"ID")).collect();
    assert_eq!(headings, ["h-A", "h-B"]);
    assert_eq!(parts.len(), 3);
    assert_eq!(kids(&out, &parts[0]), [owner_of_content(&out, 0, 0), owner_of_annot(&out, 0, 0)]);
    assert_eq!(kids(&out, &parts[1]), [owner_of_content(&out, 1, 0), owner_of_content(&out, 2, 0), owner_of_annot(&out, 1, 0)]);
    assert_eq!(kids(&out, &parts[2]), [owner_of_content(&out, 3, 0)]);
    assert_eq!(out.resolve(owner_of_content(&out, 3, 1).get(b"P").unwrap()).as_dict(), Some(&parts[2]));
    assert_eq!(ua_claim(&out), None, "splitting a structure element cannot guarantee PDF/UA");
    // A's runs next to each other: the tags follow the pages, and the claim stands.
    let together: [Run<'_>; 3] = [(0, "a", &a, Some(&[0])), (0, "a", &a, Some(&[1])), (1, "b", &b, None)];
    let out = full_roundtrip(&combine_grouped(&together).unwrap());
    assert_eq!(labels(&out), ["A1", "A2", "B1", "B2"]);
    assert!(ua_claim(&out).is_some_and(|x| x.contains("<pdfuaid:part>1</pdfuaid:part>")));
}

#[test]
fn grouped_runs_split_a_single_element_with_content_on_both_pages() {
    // One paragraph owns content on two pages. Only its first fragment may keep its ID.
    let mut objs = tagged_objects("A", "fr-FR", "H1", None);
    objs[2] = objs[2].replace(" /Annots [8 0 R]", "");
    objs[3] = objs[3].replace("/StructParents 1", "/StructParents 1 /Annots [8 0 R]");
    objs[9] = "<< /Type /StructElem /S /Document /P 9 0 R /K 11 0 R >>".into();
    objs[10] = "<< /Type /StructElem /S /P /ID (h-A) /P 10 0 R /Pg 3 0 R /K [0 \
        << /Type /MCR /Pg 4 0 R /MCID 0 >> << /Type /MCR /Pg 4 0 R /MCID 1 >> << /Type /OBJR /Pg 4 0 R /Obj 8 0 R >>] >>"
        .into();
    let a = build_tagged(&objs);
    let b = doc_tagged("B", "en-US", "H1", false);
    let runs: [Run<'_>; 3] = [(0, "a", &a, Some(&[0])), (1, "b", &b, None), (0, "a", &a, Some(&[1]))];
    let out = full_roundtrip(&combine_grouped(&runs).unwrap());
    let parts = kids(&out, &document_element(&out));
    let first = owner_of_content(&out, 0, 0);
    let last = owner_of_content(&out, 3, 0);
    assert_eq!(text(&first, b"ID"), "h-A");
    assert!(!last.contains(b"ID"));
    assert_eq!(kids(&out, &parts[0]), [first]);
    assert_eq!(last, owner_of_content(&out, 3, 1));
    assert_eq!(last, owner_of_annot(&out, 3, 0));
    assert_eq!(kids(&out, &last).len(), 3);
    assert_eq!(kids(&out, &parts[2]), [last]);
}

#[test]
fn grouped_runs_keep_an_object_shared_across_pages_with_one_owner() {
    // One element names the same annotation twice around A's two pages: the parent tree has one
    // owner for it, so both references stay in one fragment, whether or not they name a page.
    let (on_first, on_last) = ("<< /Type /OBJR /Pg 3 0 R /Obj 8 0 R >>", "<< /Type /OBJR /Pg 4 0 R /Obj 8 0 R >>");
    let unpaged = "<< /Type /OBJR /Obj 8 0 R >>";
    let (first, last) = ("<< /Type /MCR /Pg 3 0 R /MCID 0 >>", "<< /Type /MCR /Pg 4 0 R /MCID 0 >>");
    for k in [format!("{on_first} {on_last}"), format!("{first} {unpaged} {on_last}"), format!("{first} {unpaged} {last} {unpaged}")] {
        let mut objs = tagged_objects("A", "fr-FR", "H1", None);
        objs[3] = objs[3].replace("/StructParents 1", "/StructParents 1 /Annots [8 0 R]");
        objs[9] = "<< /Type /StructElem /S /Document /P 9 0 R /K 11 0 R >>".into();
        objs[10] = format!("<< /Type /StructElem /S /Link /P 10 0 R /K [{k}] >>");
        let a = build_tagged(&objs);
        let b = doc_tagged("B", "en-US", "H1", false);
        let runs: [Run<'_>; 3] = [(0, "a", &a, Some(&[0])), (1, "b", &b, None), (0, "a", &a, Some(&[1]))];
        let out = full_roundtrip(&combine_grouped(&runs).unwrap());
        let owner = owner_of_annot(&out, 0, 0);
        assert_eq!(kids(&out, &owner).iter().filter(|k| k.name(b"Type") == Some(&b"OBJR"[..])).count(), 2, "{k}");
        assert_eq!(owner, owner_of_annot(&out, 3, 0), "{k}");
    }
}

#[test]
fn grouped_runs_keep_an_unpaged_top_level_element_within_its_source() {
    // B opens with an empty section, then has paged elements or nothing else. Either way the
    // section stays with B, not with the run of A's last element.
    let a = doc_tagged("A", "en-US", "H1", false);
    for tree in ["[10 0 R 11 0 R 12 0 R 13 0 R]", "10 0 R"] {
        let mut objs = tagged_objects("B", "en-US", "H1", None);
        objs[8] = objs[8].replace("/K 10 0 R", &format!("/K {tree}"));
        objs[9] = "<< /Type /StructElem /S /Sect /P 9 0 R >>".into();
        let b = build_tagged(&objs);
        let runs: [Run<'_>; 3] = [(0, "a", &a, Some(&[0])), (1, "b", &b, None), (0, "a", &a, Some(&[1]))];
        let out = full_roundtrip(&combine_grouped(&runs).unwrap());
        let parts = kids(&out, &document_element(&out));
        let at = parts.iter().position(|p| p.name(b"S") == Some(&b"Sect"[..]));
        assert_eq!(at, Some(1), "{tree}");
    }
}

#[test]
fn combine_keeps_the_pdfua_2_revision() {
    let build_ua = |p: &str, ua: &str| open(build(&tagged_objects(p, "en-US", "H1", Some(ua)), "/Root 1 0 R /Info 17 0 R"));
    let ua2 = "pdfuaid:part=\"2\" pdfuaid:rev=\"2024\"";
    let (a, b) = (build_ua("A", ua2), build_ua("B", ua2));
    // Combine writes a 1.7 file with page destinations, which PDF/UA-2 does not accept: no claim.
    let out = combine(&[("a", &a), ("b", &b)]).unwrap();
    assert_eq!(ua_claim(&out), None);
    assert!(tree_root(&out).is_some(), "the tags are carried all the same");
    // Part 1 stays claimed, with its revision.
    let one = |p: &str| build_ua(p, "pdfuaid:part=\"1\" pdfuaid:rev=\"2014\"");
    let xmp = ua_claim(&combine(&[("a", &one("A")), ("b", &one("B"))]).unwrap()).expect("a PDF/UA-1 claim");
    assert!(xmp.contains("<pdfuaid:part>1</pdfuaid:part>") && xmp.contains("<pdfuaid:rev>2014</pdfuaid:rev>"), "{xmp}");
}

#[test]
fn combine_gives_each_element_its_own_id() {
    // Two files numbering their IDs the same way: the second's element gets a new ID, the ID
    // tree names each element by its own, and the table headers that named it follow.
    let mut objs = tagged_objects("A", "en-US", "H1", Some("pdfuaid:part=\"1\""));
    objs[11] =
        "<< /Type /StructElem /S /P /P 10 0 R /Pg 4 0 R /K [0 << /Type /MCR /Pg 4 0 R /MCID 1 >>] /A << /O /Table /Headers [(h-A)] >> >>".into();
    let a = open(build(&objs, "/Root 1 0 R /Info 17 0 R"));
    let out = full_roundtrip(&combine(&[("a", &a), ("again", &a)]).unwrap());
    let (first, second) = (owner_of_content(&out, 0, 0), owner_of_content(&out, 2, 0));
    assert_eq!((text(&first, b"ID"), text(&second, b"ID")), ("h-A".to_string(), "h-A-2".to_string()));
    let ids = out.resolve(tree_root(&out).unwrap().get(b"IDTree").unwrap()).as_dict().cloned().unwrap();
    let names = ids.get(b"Names").unwrap().as_array().unwrap().clone();
    assert_eq!(names.len(), 4);
    for pair in names.chunks(2) {
        let id = pair[0].as_string().unwrap().to_text();
        assert_eq!(text(out.resolve(&pair[1]).as_dict().unwrap(), b"ID"), id, "the ID tree names {id}'s own element");
    }
    let headers = |page| {
        let para = owner_of_content(&out, page, 1);
        let attrs = out.resolve(para.get(b"A").unwrap()).as_dict().cloned().unwrap();
        attrs.get(b"Headers").unwrap().as_array().unwrap().iter().map(|h| h.as_string().unwrap().to_text()).collect::<Vec<_>>()
    };
    assert_eq!(headers(1), ["h-A"]);
    assert_eq!(headers(3), ["h-A-2"]);
}

#[test]
fn combine_keeps_mark_info_user_properties() {
    let mut objs = tagged_objects("A", "en-US", "H1", None);
    objs[0] = "<< /Type /Catalog /Pages 2 0 R /StructTreeRoot 9 0 R /MarkInfo << /Marked true /UserProperties true >> /Lang (en-US) >>".into();
    let a = open(build(&objs, "/Root 1 0 R /Info 17 0 R"));
    let mark_info = |out: &Document| out.resolve(catalog(out).get(b"MarkInfo").unwrap()).as_dict().cloned().unwrap();
    let out = full_roundtrip(&combine(&[("b", &doc_tagged("B", "en-US", "H1", false)), ("a", &a)]).unwrap());
    assert_eq!(mark_info(&out).get(b"UserProperties"), Some(&Object::Bool(true)));
    // Without it, it isn't added.
    let out = combine(&[("b", &doc_tagged("B", "en-US", "H1", false))]).unwrap();
    assert!(!mark_info(&out).contains(b"UserProperties"));
}

#[test]
fn combine_shares_one_copy_of_a_value_class_map_entries_share() {
    // Many class names on one attribute array: copied once, not once per name.
    let mut objs = tagged_objects("A", "en-US", "H1", None);
    let classes: String = (0..50).map(|i| format!("/C{i} 18 0 R ")).collect();
    objs[8] = format!("<< /Type /StructTreeRoot /K 10 0 R /ParentTree 14 0 R /ParentTreeNextKey 3 /ClassMap << {classes}>> /IDTree 15 0 R >>");
    objs.push("[<< /O /Layout /Placement /Block >> << /O /Layout /SpaceBefore 4 >>]".into()); // 18
    let a = open(build(&objs, "/Root 1 0 R /Info 17 0 R"));
    let out = combine(&[("a", &a)]).unwrap();
    let class_map = out.resolve(tree_root(&out).unwrap().get(b"ClassMap").unwrap()).as_dict().cloned().unwrap();
    let copies: HashSet<_> = class_map.iter().map(|(_, v)| v.as_ref().expect("a reference to the copy")).collect();
    assert_eq!(class_map.len(), 50);
    assert_eq!(copies.len(), 1, "one copy for every name");
}

#[test]
fn combine_drops_an_object_reference_to_a_page_left_out() {
    // A form XObject both pages use; the figure names its rendering on the second page only.
    let mut objs = tagged_objects("A", "en-US", "H1", None);
    objs[2] = "<< /Type /Page /Parent 2 0 R /Contents 5 0 R /Resources << /Font << /F1 7 0 R >> /XObject << /Fx 18 0 R >> >> /StructParents 0 /Annots [8 0 R] >>".into();
    objs[3] =
        "<< /Type /Page /Parent 2 0 R /Contents 6 0 R /Resources << /Font << /F1 7 0 R >> /XObject << /Fx 18 0 R >> >> /StructParents 1 >>".into();
    objs[9] = "<< /Type /StructElem /S /Document /P 9 0 R /K [11 0 R 12 0 R 13 0 R 19 0 R] >>".into();
    objs.push("<< /Type /XObject /Subtype /Form /BBox [0 0 10 10] /Length 0 >>\nstream\n\nendstream".into()); // 18
    objs.push("<< /Type /StructElem /S /Figure /P 10 0 R /Alt (A figure) /K << /Type /OBJR /Obj 18 0 R /Pg 4 0 R >> >>".into()); // 19
    let a = open(build(&objs, "/Root 1 0 R /Info 17 0 R"));
    let out = full_roundtrip(&combine_selected(&[("a", &a, Some(&[0]))]).unwrap());
    let kept: Vec<Vec<u8>> = all_elements(&out).iter().filter_map(|e| e.name(b"S").map(<[u8]>::to_vec)).collect();
    assert!(kept.contains(&b"Heading".to_vec()));
    assert!(!kept.contains(&b"Figure".to_vec()), "the figure went with its page: {kept:?}");
    // The whole file keeps it, with its page.
    let out = full_roundtrip(&combine(&[("a", &a)]).unwrap());
    let figure = all_elements(&out).into_iter().find(|e| e.name(b"S") == Some(b"Figure")).expect("the figure");
    let objr = kids(&out, &figure).pop().unwrap();
    assert_eq!(objr.get(b"Pg").and_then(Object::as_ref), Some(pages(&out).unwrap()[1].obj));
}

#[test]
fn combine_bounds_the_parent_tree_across_pages_and_sources() {
    // Each page has one piece of content with the highest ID carried: a few entries in the file,
    // an array of a million entries for each page. The arrays together stay within the budget.
    const HIGH: i64 = 1 << 20;
    let mut b: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R /StructTreeRoot 9 0 R /MarkInfo << /Marked true >> >>".into(), // 1
        "<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 /MediaBox [0 0 300 400] >>".into(),        // 2
    ];
    for contents in [6, 13, 14] {
        b.push(format!("<< /Type /Page /Parent 2 0 R /Contents {contents} 0 R /Resources << /Font << /F1 7 0 R >> >> >>")); // 3, 4, 5
    }
    b.push(tagged_body("P1", &[HIGH])); // 6
    b.push("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into()); // 7
    b.push("null".into()); // 8
    b.push("<< /Type /StructTreeRoot /K [10 0 R 11 0 R 12 0 R] >>".into()); // 9
    for page in 3..6 {
        b.push(format!("<< /Type /StructElem /S /P /P 9 0 R /Pg {page} 0 R /K {HIGH} >>")); // 10, 11, 12
    }
    b.push(tagged_body("P2", &[HIGH])); // 13
    b.push(tagged_body("P3", &[HIGH])); // 14
    let src = open(build(&b, "/Root 1 0 R"));
    let out = combine(&[("x", &src), ("y", &src)]).unwrap();
    assert_eq!(labels(&out), ["P1", "P2", "P3", "P1", "P2", "P3"]);
    let tree = out.resolve(tree_root(&out).unwrap().get(b"ParentTree").unwrap());
    let nums = out.resolve(tree.as_dict().unwrap().get(b"Nums").unwrap());
    let slots: usize = nums.as_array().unwrap().chunks(2).map(|e| out.resolve(&e[1]).as_array().map_or(0, |a| a.len())).sum();
    assert!(slots <= 1 << 22, "{slots} parent-tree entries");
    // The first source fits; the second's content is past the budget and stays untagged.
    for page in 0..3 {
        assert!(page_dict(&out, page).contains(b"StructParents"), "page {page}");
        assert!(!page_dict(&out, page + 3).contains(b"StructParents"), "page {}", page + 3);
    }
}

/// `objs` (as [`tagged_objects`] gives them), built.
fn build_tagged(objs: &[String]) -> Document {
    open(build(objs, "/Root 1 0 R /Info 17 0 R"))
}

#[test]
fn combine_claims_pdfua_only_for_a_files_pages_once_in_their_own_order() {
    // The tags keep the file's order: with its pages reordered, page 2's content is read first.
    let a = doc_tagged("A", "en-US", "H1", true);
    let reordered = full_roundtrip(&combine_selected(&[("a", &a, Some(&[1, 0]))]).unwrap());
    assert_eq!(labels(&reordered), ["A2", "A1"]);
    assert_eq!(ua_claim(&reordered), None, "Combiner, [1, 0]");
    // Grouped: one run in another order, or two runs next to each other in another order.
    let one: [Run<'_>; 1] = [(0, "a", &a, Some(&[1, 0]))];
    let two: [Run<'_>; 2] = [(0, "a", &a, Some(&[1])), (0, "a", &a, Some(&[0]))];
    for runs in [&one[..], &two[..]] {
        let out = full_roundtrip(&combine_grouped(runs).unwrap());
        assert_eq!(labels(&out), ["A2", "A1"]);
        assert_eq!(ua_claim(&out), None, "grouped, [1, 0]");
    }
    // In order, the claim stands on both paths.
    let in_order: [Run<'_>; 2] = [(0, "a", &a, Some(&[0])), (0, "a", &a, Some(&[1]))];
    assert!(ua_claim(&combine_grouped(&in_order).unwrap()).is_some());
    assert!(ua_claim(&combine_selected(&[("a", &a, Some(&[0, 1]))]).unwrap()).is_some());
}

#[test]
fn combine_grouped_ignores_runs_with_no_pages() {
    let (a, b) = (doc_tagged("A", "en-US", "H1", true), doc_tagged("B", "en-US", "H1", true));
    // B's empty run shows nothing between A's runs: the pages and the tags both go A then B.
    let empty: [Run<'_>; 4] = [(0, "a", &a, Some(&[0])), (1, "b", &b, Some(&[])), (0, "a", &a, Some(&[1])), (1, "b", &b, Some(&[0, 1]))];
    let out = full_roundtrip(&combine_grouped(&empty).unwrap());
    assert_eq!(labels(&out), ["A1", "A2", "B1", "B2"]);
    assert!(ua_claim(&out).is_some(), "an empty run doesn't split a file");
    // B's empty run first: B is copied first, but its pages and tags come after A's.
    let first: [Run<'_>; 3] = [(1, "b", &b, Some(&[])), (0, "a", &a, None), (1, "b", &b, None)];
    let out = full_roundtrip(&combine_grouped(&first).unwrap());
    assert_eq!(labels(&out), ["A1", "A2", "B1", "B2"]);
    let parts = kids(&out, &document_element(&out));
    assert_eq!(kids(&out, &parts[0])[0], owner_of_content(&out, 0, 0));
    assert_eq!(ua_claim(&out), None, "file order changed");
}

#[test]
fn combine_drops_the_pdfua_claim_when_a_role_means_something_else() {
    // A maps /Heading to /H1, B to /H2: the first stands, so B's headings become H1s.
    let (a, b) = (doc_tagged("A", "en-US", "H1", true), doc_tagged("B", "en-US", "H2", true));
    let out = full_roundtrip(&combine(&[("a", &a), ("b", &b)]).unwrap());
    let role_map = out.resolve(tree_root(&out).unwrap().get(b"RoleMap").unwrap()).as_dict().cloned().unwrap();
    assert_eq!(role_map.name(b"Heading"), Some(&b"H1"[..]));
    assert_eq!(ua_claim(&out), None);
    // The same mapping in both: the claim stands.
    let same = doc_tagged("B", "en-US", "H1", true);
    assert!(ua_claim(&combine(&[("a", &a), ("b", &same)]).unwrap()).is_some());
}

#[test]
fn combine_renames_a_class_another_source_gives_other_attributes() {
    // Both files name a class /Header, with a /Scope of /Column in A and /Row in B. Before, B's
    // entry was skipped, so B's heading took A's attributes.
    let with_class = |p: &str, scope: &str, c: &str| {
        let mut objs = tagged_objects(p, "en-US", "H1", Some("pdfuaid:part=\"1\""));
        objs[8] = format!(
            "<< /Type /StructTreeRoot /K 10 0 R /ParentTree 14 0 R /ParentTreeNextKey 3 /RoleMap << /Heading /H1 >> /ClassMap << /Header << /O /Table /Scope /{scope} >> >> /IDTree 15 0 R >>"
        );
        objs[10] = format!("<< /Type /StructElem /S /Heading /P 10 0 R /Pg 3 0 R /K 0 /ID (h-{p}) /Alt (Heading {p}) /C {c} >>");
        build_tagged(&objs)
    };
    let (a, b, c) = (with_class("A", "Column", "/Header"), with_class("B", "Row", "[/Header 0]"), with_class("C", "Column", "/Header"));
    let out = full_roundtrip(&combine(&[("a", &a), ("b", &b), ("c", &c)]).unwrap());
    let class_map = out.resolve(tree_root(&out).unwrap().get(b"ClassMap").unwrap()).as_dict().cloned().unwrap();
    let scope = |class: &[u8]| {
        let attrs = out.resolve(class_map.get(class).unwrap_or_else(|| panic!("no class {}", String::from_utf8_lossy(class))));
        attrs.as_dict().and_then(|d| d.name(b"Scope").map(<[u8]>::to_vec)).unwrap()
    };
    assert_eq!(class_map.len(), 2, "C gives /Header the same attributes as A: no new name");
    assert_eq!(scope(b"Header"), b"Column");
    assert_eq!(scope(b"Header-2"), b"Row");
    let class_of = |alt: &str| {
        let e = all_elements(&out).into_iter().find(|e| text(e, b"Alt") == alt).expect("the heading");
        out.resolve(e.get(b"C").unwrap()).as_ref().clone()
    };
    assert_eq!(class_of("Heading A"), Object::name("Header"));
    assert_eq!(class_of("Heading B"), Object::Array(vec![Object::name("Header-2"), Object::Int(0)]));
    assert_eq!(class_of("Heading C"), Object::name("Header"));
    assert!(ua_claim(&out).is_some(), "every element keeps its own attributes");
}

/// Two tagged files that both name a class /Header, with other attributes: the second's heading and
/// paragraph have `c` as their `/C`s, and `extra` are its objects from 18 on. Combined.
fn combine_with_a_class_clash(c: [&str; 2], extra: &[&str]) -> Document {
    let with_class = |p: &str, scope: &str| {
        let mut objs = tagged_objects(p, "en-US", "H1", None);
        objs[8] = format!(
            "<< /Type /StructTreeRoot /K 10 0 R /ParentTree 14 0 R /ParentTreeNextKey 3 /ClassMap << /Header << /O /Table /Scope /{scope} >> >> /IDTree 15 0 R >>"
        );
        objs[10] = format!("<< /Type /StructElem /S /Heading /P 10 0 R /Pg 3 0 R /K 0 /ID (h-{p}) /C {} >>", c[0]);
        objs[11] = format!("<< /Type /StructElem /S /P /P 10 0 R /Pg 4 0 R /K [0 << /Type /MCR /Pg 4 0 R /MCID 1 >>] /C {} >>", c[1]);
        objs.extend(extra.iter().map(|o| o.to_string()));
        build_tagged(&objs)
    };
    combine(&[("a", &with_class("A", "Column")), ("b", &with_class("B", "Row"))]).unwrap()
}

#[test]
fn combine_shares_one_renamed_class_list_elements_share() {
    // One list for both elements stays one list when a class in it takes a new name: a copy for
    // each would grow with elements times classes. So does one each element reaches through a
    // reference of its own; a direct list stays direct.
    for (c, extra) in [
        (["18 0 R"; 2], ["[/Header 0 /Other]"].as_slice()),
        (["19 0 R", "20 0 R"], &["[/Header 0 /Other]", "18 0 R", "18 0 R"]),
        (["[/Header 0 /Other]"; 2], &[]),
    ] {
        let out = combine_with_a_class_clash(c, extra);
        let (heading, para) = (owner_of_content(&out, 2, 0), owner_of_content(&out, 3, 1));
        let list = out.resolve(heading.get(b"C").unwrap()).as_ref().clone();
        assert_eq!(list, Object::Array(vec![Object::name("Header-2"), Object::Int(0), Object::name("Other")]));
        assert_eq!(heading.get(b"C"), para.get(b"C"));
        assert_eq!(heading.get(b"C").and_then(Object::as_ref).is_some(), !extra.is_empty(), "an indirect list stays one object");
        // The first file's elements keep the name.
        let first = out.resolve(owner_of_content(&out, 0, 0).get(b"C").unwrap()).as_array().cloned().unwrap();
        assert_eq!(first[0], Object::name("Header"));
    }
}

#[test]
fn combine_renames_a_class_named_indirectly_in_a_list() {
    let out = combine_with_a_class_clash(["[18 0 R 0 19 0 R]"; 2], &["/Header", "/Other"]);
    let names = |page, mcid| {
        let list = out.resolve(owner_of_content(&out, page, mcid).get(b"C").unwrap()).as_array().cloned().unwrap();
        list.iter().map(|c| out.resolve(c).as_ref().clone()).collect::<Vec<_>>()
    };
    let expected = |header: &str| vec![Object::name(header), Object::Int(0), Object::name("Other")];
    assert_eq!(names(0, 0), expected("Header"));
    assert_eq!(names(2, 0), expected("Header-2"));
    assert_eq!(names(3, 1), expected("Header-2"));
}

#[test]
fn combine_renames_headers_in_class_attributes() {
    // The same file twice: its class names the header by an ID the second copy's header no longer
    // has, so the second needs a class of its own naming the new ID.
    for (class, extra) in [
        ("<< /O /Table /Headers [(h-A)] >>", [].as_slice()),
        ("18 0 R", &["[<< /O /Layout >> 19 0 R]", "<< /O /Table /Headers 20 0 R >>", "[21 0 R]", "(h-A)"]),
    ] {
        let mut objs = tagged_objects("A", "en-US", "H1", Some("pdfuaid:part=\"1\""));
        objs[8] = format!(
            "<< /Type /StructTreeRoot /K 10 0 R /ParentTree 14 0 R /ParentTreeNextKey 3 /RoleMap << /Heading /H1 >> /ClassMap << /Cell {class} /Plain << /O /Layout >> >> /IDTree 15 0 R >>"
        );
        objs[11] = "<< /Type /StructElem /S /P /P 10 0 R /Pg 4 0 R /K [0 << /Type /MCR /Pg 4 0 R /MCID 1 >>] /C /Cell >>".into();
        objs.extend(extra.iter().map(|o| o.to_string()));
        let a = build_tagged(&objs);
        let out = full_roundtrip(&combine(&[("a", &a), ("again", &a)]).unwrap());
        let class_map = out.resolve(tree_root(&out).unwrap().get(b"ClassMap").unwrap()).as_dict().cloned().unwrap();
        // The header a cell's class names, and the header element's own ID.
        let headers = |first| {
            let name = owner_of_content(&out, first + 1, 1).name(b"C").unwrap().to_vec();
            let attrs = out.resolve(class_map.get(&name).unwrap());
            let table = attrs.as_array().map_or_else(|| attrs.clone(), |list| out.resolve(&list[1]));
            let list = out.resolve(table.as_dict().unwrap().get(b"Headers").unwrap());
            let named = out.resolve(&list.as_array().unwrap()[0]).as_string().unwrap().to_text();
            (named, text(&owner_of_content(&out, first, 0), b"ID"))
        };
        assert_eq!(headers(0), ("h-A".to_string(), "h-A".to_string()));
        assert_eq!(headers(2), ("h-A-2".to_string(), "h-A-2".to_string()));
        assert_eq!(class_map.len(), 3, "/Plain is the same in both");
        assert!(ua_claim(&out).is_some());
    }
}

/// [`tagged_objects`] in the PDF 2.0 namespace (object 18), with a MathML namespace (19) listed
/// too, claiming PDF/UA-2; its `Document` element in the namespace `document_ns`.
fn namespaced_objects(p: &str, document_ns: u32) -> Vec<String> {
    namespaced_objects_claiming(p, document_ns, "pdfuaid:part=\"2\" pdfuaid:rev=\"2024\"")
}

/// [`namespaced_objects`] with the XMP declaration `ua`.
fn namespaced_objects_claiming(p: &str, document_ns: u32, ua: &str) -> Vec<String> {
    let mut objs = tagged_objects(p, "en-US", "H1", Some(ua));
    objs[8] = "<< /Type /StructTreeRoot /K 10 0 R /ParentTree 14 0 R /ParentTreeNextKey 3 /IDTree 15 0 R /Namespaces [18 0 R 19 0 R] >>".into();
    objs[9] = format!("<< /Type /StructElem /S /Document /NS {document_ns} 0 R /P 9 0 R /K [11 0 R 12 0 R 13 0 R] >>");
    objs[10] = format!("<< /Type /StructElem /S /H1 /NS 18 0 R /P 10 0 R /Pg 3 0 R /K 0 /ID (h-{p}) >>");
    objs[11] = "<< /Type /StructElem /S /P /NS 18 0 R /P 10 0 R /Pg 4 0 R /K [0 << /Type /MCR /Pg 4 0 R /MCID 1 >>] >>".into();
    objs[12] = "<< /Type /StructElem /S /Link /NS 18 0 R /P 10 0 R /Pg 3 0 R /K << /Type /OBJR /Obj 8 0 R >> >>".into();
    objs.push("<< /Type /Namespace /NS (http://iso.org/pdf2/ssn) >>".into()); // 18
    objs.push("<< /Type /Namespace /NS (http://www.w3.org/1998/Math/MathML) >>".into()); // 19
    objs
}

#[test]
fn combine_carries_the_sources_namespaces() {
    let (a, b) = (build_tagged(&namespaced_objects("A", 18)), build_tagged(&namespaced_objects("B", 18)));
    let out = full_roundtrip(&combine(&[("a", &a), ("b", &b)]).unwrap());
    let root = tree_root(&out).unwrap();
    let listed: HashSet<ObjRef> =
        out.resolve(root.get(b"Namespaces").expect("/Namespaces")).as_array().unwrap().iter().filter_map(Object::as_ref).collect();
    assert_eq!(listed.len(), 4, "each source's two namespaces");
    for e in all_elements(&out) {
        let ns = e.get(b"NS").and_then(Object::as_ref).expect("every element in a namespace");
        assert!(listed.contains(&ns), "{:?} names a namespace the root lists", e.name(b"S"));
        assert_eq!(text(out.resolve(&Object::Ref(ns)).as_dict().unwrap(), b"NS"), "http://iso.org/pdf2/ssn");
    }
    assert_eq!(document_element(&out).name(b"S"), Some(&b"Document"[..]));
    assert_eq!(ua_claim(&out), None, "PDF/UA-2 is not claimed");
    // A source's Document in another namespace can't become a Part there: the tags still go, with
    // both namespaces, and so does a PDF/UA-1 claim.
    let math = build_tagged(&namespaced_objects("B", 19));
    assert!(tree_root(&combine(&[("a", &a), ("b", &math)]).unwrap()).is_some());
    let one = |p: &str, ns| build_tagged(&namespaced_objects_claiming(p, ns, "pdfuaid:part=\"1\""));
    assert!(ua_claim(&combine(&[("a", &one("A", 18)), ("b", &one("B", 18))]).unwrap()).is_some());
    assert_eq!(ua_claim(&combine(&[("a", &one("A", 18)), ("b", &one("B", 19))]).unwrap()), None);
}

#[test]
fn combine_carries_a_marked_content_id_held_indirectly() {
    let mut objs = tagged_objects("A", "en-US", "H1", None);
    objs[10] = "<< /Type /StructElem /S /Heading /P 10 0 R /Pg 3 0 R /K 18 0 R /ID (h-A) >>".into();
    objs.push("0".into()); // 18
    let out = full_roundtrip(&combine(&[("a", &build_tagged(&objs))]).unwrap());
    assert_eq!(text(&owner_of_content(&out, 0, 0), b"ID"), "h-A");
}

#[test]
fn combine_shares_one_copy_of_a_ref_array_reached_through_references_of_their_own() {
    let mut objs = tagged_objects("A", "en-US", "H1", None);
    objs[10] = "<< /Type /StructElem /S /Heading /P 10 0 R /Pg 3 0 R /K 0 /ID (h-A) /Ref 18 0 R >>".into();
    objs[11] = "<< /Type /StructElem /S /P /P 10 0 R /Pg 4 0 R /K [0 << /Type /MCR /Pg 4 0 R /MCID 1 >>] /Ref 19 0 R >>".into();
    objs.push("19 0 R".into()); // 18
    objs.push("20 0 R".into()); // 19
    objs.push("[13 0 R]".into()); // 20
    let out = combine(&[("a", &build_tagged(&objs))]).unwrap();
    let (heading, para) = (owner_of_content(&out, 0, 0), owner_of_content(&out, 1, 1));
    let shared = heading.get(b"Ref").and_then(Object::as_ref).expect("an indirect /Ref");
    assert_eq!(para.get(b"Ref").and_then(Object::as_ref), Some(shared), "one copy for both");
}

#[test]
fn combine_shares_one_copy_of_a_ref_array_elements_share() {
    let mut objs = tagged_objects("A", "en-US", "H1", None);
    objs[10] = "<< /Type /StructElem /S /Heading /P 10 0 R /Pg 3 0 R /K 0 /ID (h-A) /Ref 18 0 R >>".into();
    objs[11] = "<< /Type /StructElem /S /P /P 10 0 R /Pg 4 0 R /K [0 << /Type /MCR /Pg 4 0 R /MCID 1 >>] /Ref 18 0 R >>".into();
    objs.push("[13 0 R]".into()); // 18
    let out = combine(&[("a", &build_tagged(&objs))]).unwrap();
    let (heading, para) = (owner_of_content(&out, 0, 0), owner_of_content(&out, 1, 1));
    let shared = heading.get(b"Ref").and_then(Object::as_ref).expect("an indirect /Ref");
    assert_eq!(para.get(b"Ref").and_then(Object::as_ref), Some(shared), "one copy for both");
    let named = out.resolve(&Object::Ref(shared)).as_array().unwrap().clone();
    assert_eq!(out.resolve(&named[0]).as_dict().unwrap().name(b"S"), Some(&b"Link"[..]));
}

#[test]
fn combine_renames_headers_in_an_indirect_attribute_array() {
    let mut objs = tagged_objects("A", "en-US", "H1", None);
    objs[11] = "<< /Type /StructElem /S /P /P 10 0 R /Pg 4 0 R /K [0 << /Type /MCR /Pg 4 0 R /MCID 1 >>] /A 18 0 R >>".into();
    objs.push("[<< /O /Table /Headers [(h-A)] >> /Unrelated]".into()); // 18
    let a = build_tagged(&objs);
    let out = full_roundtrip(&combine(&[("a", &a), ("again", &a)]).unwrap());
    let attrs = |page| {
        let held = out.resolve(owner_of_content(&out, page, 1).get(b"A").unwrap()).as_array().cloned().unwrap();
        let headers = out.resolve(&held[0]).as_dict().unwrap().get(b"Headers").unwrap().as_array().unwrap().clone();
        (headers.iter().map(|h| h.as_string().unwrap().to_text()).collect::<Vec<_>>(), held[1].clone())
    };
    assert_eq!(attrs(1).0, ["h-A"]);
    assert_eq!(attrs(3), (vec!["h-A-2".to_string()], Object::name("Unrelated")));
}

#[test]
fn combine_drops_the_pdfua_claim_when_attributes_are_too_deep_to_copy() {
    let mut objs = tagged_objects("A", "en-US", "H1", Some("pdfuaid:part=\"1\""));
    let deep = format!("{}{}", "[".repeat(40), "]".repeat(40));
    objs[11] =
        format!("<< /Type /StructElem /S /P /P 10 0 R /Pg 4 0 R /K [0 << /Type /MCR /Pg 4 0 R /MCID 1 >>] /A << /O /UserProperties /P {deep} >> >>");
    assert_eq!(ua_claim(&combine(&[("a", &build_tagged(&objs))]).unwrap()), None);
    // Shallow attributes copy whole, and the claim stands.
    objs[11] =
        "<< /Type /StructElem /S /P /P 10 0 R /Pg 4 0 R /K [0 << /Type /MCR /Pg 4 0 R /MCID 1 >>] /A << /O /UserProperties /P [[[]]] >> >>".into();
    assert!(ua_claim(&combine(&[("a", &build_tagged(&objs))]).unwrap()).is_some());
}

#[test]
fn combine_reads_the_pdfua_part_with_spaces_around_the_equals_sign() {
    let objs = tagged_objects("A", "en-US", "H1", Some("pdfuaid:part = \"1\""));
    let xmp = ua_claim(&combine(&[("a", &build_tagged(&objs))]).unwrap()).expect("the claim is read");
    assert!(xmp.contains("<pdfuaid:part>1</pdfuaid:part>"), "{xmp}");
}

#[test]
fn combine_does_not_claim_pdfua_2_without_a_revision() {
    let a = build_tagged(&tagged_objects("A", "en-US", "H1", Some("pdfuaid:part=\"2\"")));
    assert_eq!(ua_claim(&combine(&[("a", &a), ("again", &a)]).unwrap()), None);
    // With one, it is not claimed either (Combine does not write a PDF/UA-2 file).
    let a = build_tagged(&tagged_objects("A", "en-US", "H1", Some("pdfuaid:part=\"2\" pdfuaid:rev=\"2024\"")));
    assert_eq!(ua_claim(&combine(&[("a", &a), ("again", &a)]).unwrap()), None);
}

#[test]
fn combine_numbers_repeated_ids_one_after_another() {
    // The same file many times, whose paragraph already has a numbered ID: every element of the
    // result still gets an ID of its own, and the ID tree names each element by it.
    let mut objs = tagged_objects("A", "en-US", "H1", None);
    objs[11] = "<< /Type /StructElem /S /P /P 10 0 R /Pg 4 0 R /K [0 << /Type /MCR /Pg 4 0 R /MCID 1 >>] /ID (h-A-3) >>".into();
    let a = build_tagged(&objs);
    const COPIES: usize = 40;
    let files: Vec<(&str, &Document)> = (0..COPIES).map(|_| ("a", &a)).collect();
    let out = combine(&files).unwrap();
    let ids = out.resolve(tree_root(&out).unwrap().get(b"IDTree").unwrap()).as_dict().cloned().unwrap();
    let names = ids.get(b"Names").unwrap().as_array().unwrap().clone();
    assert_eq!(names.len(), COPIES * 2 * 2, "an ID and its element for the heading and the paragraph of each copy");
    let listed: HashSet<String> = names.chunks(2).map(|p| p[0].as_string().unwrap().to_text()).collect();
    assert_eq!(listed.len(), COPIES * 2, "no ID twice");
    for pair in names.chunks(2) {
        let id = pair[0].as_string().unwrap().to_text();
        assert_eq!(text(out.resolve(&pair[1]).as_dict().unwrap(), b"ID"), id, "the ID tree names {id}'s own element");
    }
}

#[test]
fn combine_leaves_the_document_language_unset_after_a_tagged_source_with_none() {
    let tagged = |p: &str, lang: &str| doc_tagged(p, lang, "H1", false);
    let langs = |out: &Document| kids(out, &document_element(out)).iter().map(|p| text(p, b"Lang")).collect::<Vec<_>>();
    // A has none, B is French: A's text would be read as French by a document language.
    let out = combine(&[("a", &tagged("A", "")), ("b", &tagged("B", "fr-FR")), ("c", &tagged("C", "de-DE"))]).unwrap();
    assert!(!catalog(&out).contains(b"Lang"), "no document language");
    assert_eq!(langs(&out), ["", "fr-FR", "de-DE"], "each source's own language is on its own elements");
    // With A's own, as before: the document's is A's, and a later source in another one has its own.
    let out = combine(&[("a", &tagged("A", "en-US")), ("b", &tagged("B", "fr-FR")), ("c", &tagged("C", "en-US"))]).unwrap();
    assert_eq!(text(&catalog(&out), b"Lang"), "en-US");
    assert_eq!(langs(&out), ["", "fr-FR", ""]);
    // B has none, after A's French: B's text would be read as French, so there is no document
    // language and A's elements name theirs, as does C's, which matched A's.
    let out = combine(&[("a", &tagged("A", "fr-FR")), ("b", &tagged("B", "")), ("c", &tagged("C", "fr-FR"))]).unwrap();
    assert!(!catalog(&out).contains(b"Lang"), "no document language");
    assert_eq!(langs(&out), ["fr-FR", "", "fr-FR"]);
    // A source that brings no element has no say: here A's page has no tags.
    let mut objs = tagged_objects("A", "", "H1", None);
    objs[9] = "<< /Type /StructElem /S /Document /P 9 0 R /K [11 0 R] >>".into();
    let a = build_tagged(&objs);
    let out = combine_selected(&[("b", &tagged("B", "fr-FR"), None), ("a", &a, Some(&[1]))]).unwrap();
    assert_eq!(text(&catalog(&out), b"Lang"), "fr-FR", "the pages of a source with none that carry no tags");
}

/// [`tagged_objects`] claiming PDF/UA-1, its root's role map `map` (entries, or none) and `extra`
/// its objects from 18 on.
fn with_role_map(p: &str, map: &str, extra: &[&str]) -> Document {
    let mut objs = tagged_objects(p, "en-US", "H1", Some("pdfuaid:part=\"1\""));
    let role_map = if map.is_empty() { String::new() } else { format!("/RoleMap << {map} >>") };
    objs[8] = format!("<< /Type /StructTreeRoot /K 10 0 R /ParentTree 14 0 R /ParentTreeNextKey 3 {role_map} /IDTree 15 0 R >>");
    objs.extend(extra.iter().map(|o| o.to_string()));
    build_tagged(&objs)
}

#[test]
fn combine_drops_the_pdfua_claim_when_one_source_maps_a_role_another_uses_unmapped() {
    // A role only B maps would change A's elements of that role too (and the other way round).
    let (mapped, plain) = (with_role_map("A", "/Heading /H1", &[]), with_role_map("B", "", &[]));
    for sources in [[("a", &mapped), ("b", &plain)], [("a", &plain), ("b", &mapped)]] {
        let out = combine(&sources).unwrap();
        let role_map = out.resolve(tree_root(&out).unwrap().get(b"RoleMap").unwrap()).as_dict().cloned().unwrap();
        assert_eq!(role_map.name(b"Heading"), Some(&b"H1"[..]));
        assert_eq!(ua_claim(&out), None);
    }
    // Neither maps it, or both do, to the same: nothing changes meaning.
    assert!(ua_claim(&combine(&[("a", &plain), ("b", &with_role_map("B", "", &[]))]).unwrap()).is_some());
    assert!(ua_claim(&combine(&[("a", &mapped), ("b", &with_role_map("B", "/Heading /H1", &[]))]).unwrap()).is_some());
    // The new `Document` element is nobody's to map.
    assert_eq!(ua_claim(&combine(&[("a", &with_role_map("A", "/Document /Div", &[]))]).unwrap()), None);
}

#[test]
fn combine_reads_a_role_mapped_to_a_name_held_indirectly() {
    let indirect = with_role_map("A", "/Heading 18 0 R", &["/H1"]);
    let direct = with_role_map("B", "/Heading /H1", &[]);
    let out = combine(&[("a", &indirect), ("b", &direct)]).unwrap();
    let role_map = out.resolve(tree_root(&out).unwrap().get(b"RoleMap").unwrap()).as_dict().cloned().unwrap();
    assert_eq!(role_map.name(b"Heading"), Some(&b"H1"[..]), "the mapping is in the result");
    assert!(ua_claim(&out).is_some(), "the same role twice");
    // Another role than the direct one: the first stands and the claim goes, whichever holds it.
    let other = with_role_map("B", "/Heading /H2", &[]);
    assert_eq!(ua_claim(&combine(&[("a", &indirect), ("b", &other)]).unwrap()), None);
    assert_eq!(ua_claim(&combine(&[("a", &other), ("b", &indirect)]).unwrap()), None);
}

#[test]
fn combine_reads_an_id_held_indirectly() {
    let mut objs = tagged_objects("A", "en-US", "H1", None);
    objs[8] = "<< /Type /StructTreeRoot /K 10 0 R /ParentTree 14 0 R /ParentTreeNextKey 3 >>".into();
    objs[10] = "<< /Type /StructElem /S /Heading /P 10 0 R /Pg 3 0 R /K 0 /ID 18 0 R >>".into();
    objs.push("(h-A)".into()); // 18
    let a = build_tagged(&objs);
    let out = full_roundtrip(&combine(&[("a", &a), ("again", &a)]).unwrap());
    let id = |page| {
        let heading = owner_of_content(&out, page, 0);
        out.resolve(heading.get(b"ID").unwrap()).as_string().unwrap().to_text()
    };
    assert_eq!((id(0), id(2)), ("h-A".to_string(), "h-A-2".to_string()));
    let ids = out.resolve(tree_root(&out).expect("a tree").get(b"IDTree").expect("an ID tree")).as_dict().cloned().unwrap();
    assert_eq!(ids.get(b"Names").unwrap().as_array().unwrap().len(), 4);
}

#[test]
fn combine_renames_headers_named_by_an_indirect_array() {
    // The cell's table attributes name the header by an array of its own, or by an attribute
    // object that does.
    for (attrs, extra) in [
        ("<< /O /Table /Headers 18 0 R >>", ["[(h-A)]"].as_slice()),
        ("19 0 R", &["[(h-A)]", "<< /O /Table /Headers 18 0 R >>"]),
        ("[19 0 R]", &["[(h-A)]", "<< /O /Table /Headers 18 0 R >>"]),
        ("<< /O /Table /Headers 19 0 R >>", &["[(h-A)]", "18 0 R"]),
    ] {
        let mut objs = tagged_objects("A", "en-US", "H1", None);
        objs[11] = format!("<< /Type /StructElem /S /P /P 10 0 R /Pg 4 0 R /K [0 << /Type /MCR /Pg 4 0 R /MCID 1 >>] /A {attrs} >>");
        objs.extend(extra.iter().map(|o| o.to_string()));
        let a = build_tagged(&objs);
        let out = full_roundtrip(&combine(&[("a", &a), ("again", &a)]).unwrap());
        let named = |page| {
            let mut value = out.resolve(owner_of_content(&out, page, 1).get(b"A").unwrap()).as_ref().clone();
            if let Object::Array(list) = &value {
                value = out.resolve(&list[0]).as_ref().clone();
            }
            let headers = out.resolve(value.as_dict().unwrap().get(b"Headers").unwrap());
            out.resolve(&headers.as_array().unwrap()[0]).as_string().unwrap().to_text()
        };
        let header = |page| text(&owner_of_content(&out, page, 0), b"ID");
        assert_eq!((named(1), header(0)), ("h-A".to_string(), "h-A".to_string()), "{attrs}");
        assert_eq!((named(3), header(2)), ("h-A-2".to_string(), "h-A-2".to_string()), "{attrs}");
    }
}

/// The kept elements' roles in `doc`'s tree.
fn roles(doc: &Document) -> Vec<String> {
    all_elements(doc).iter().filter_map(|e| e.name(b"S").map(|s| String::from_utf8_lossy(s).into_owned())).collect()
}

#[test]
fn combine_drops_the_pdfua_claim_when_content_cannot_be_carried() {
    // A heading whose content has no page, and a link to an annotation that is on no page: left
    // out of the tree, so the tree is not the source's whole.
    let mut objs = tagged_objects("A", "en-US", "H1", Some("pdfuaid:part=\"1\""));
    objs[10] = "<< /Type /StructElem /S /Heading /P 10 0 R /K 0 /ID (h-A) >>".into();
    objs[9] = "<< /Type /StructElem /S /Document /P 9 0 R /K [11 0 R 12 0 R 13 0 R 18 0 R] >>".into();
    objs.push("<< /Type /StructElem /S /Link /P 10 0 R /Pg 3 0 R /K << /Type /OBJR /Obj 19 0 R >> >>".into()); // 18
    objs.push("<< /Type /Annot /Subtype /Link /Rect [0 0 5 5] >>".into()); // 19
    let out = combine(&[("a", &build_tagged(&objs))]).unwrap();
    let kept = roles(&out);
    assert!(!kept.contains(&"Heading".to_string()) && kept.iter().filter(|r| *r == "Link").count() == 1, "{kept:?}");
    assert_eq!(ua_claim(&out), None);
}

#[test]
fn combine_ignores_an_object_reference_to_an_object_the_source_does_not_have() {
    // The page lists an annotation that isn't there, and an element refers to it.
    let mut objs = tagged_objects("A", "en-US", "H1", Some("pdfuaid:part=\"1\""));
    objs[2] = "<< /Type /Page /Parent 2 0 R /Contents 5 0 R /Resources << /Font << /F1 7 0 R >> >> /StructParents 0 /Annots [8 0 R 30 0 R] >>".into();
    objs[12] = "<< /Type /StructElem /S /Link /P 10 0 R /Pg 3 0 R /K [<< /Type /OBJR /Obj 8 0 R >> << /Type /OBJR /Obj 30 0 R >>] >>".into();
    let out = full_roundtrip(&combine(&[("a", &build_tagged(&objs))]).unwrap());
    let mut held: HashSet<i64> = HashSet::new();
    for page in 0..2 {
        let dict = page_dict(&out, page);
        held.extend(dict.get(b"StructParents").and_then(Object::as_int));
        let list = dict.get(b"Annots").map(|a| out.resolve(a)).and_then(|a| a.as_array().cloned()).unwrap_or_default();
        for annot in list {
            held.extend(out.resolve(&annot).as_dict().and_then(|a| a.get(b"StructParent")).and_then(Object::as_int));
        }
    }
    let root = tree_root(&out).unwrap();
    let nums = out.resolve(out.resolve(root.get(b"ParentTree").unwrap()).as_dict().unwrap().get(b"Nums").unwrap());
    for entry in nums.as_array().unwrap().chunks(2) {
        let key = entry[0].as_int().unwrap();
        assert!(held.contains(&key), "the entry {key} is named by no page or annotation");
    }
    for e in all_elements(&out) {
        for item in kids(&out, &e).into_iter().filter(|k| k.name(b"Type") == Some(b"OBJR")) {
            assert!(out.resolve(item.get(b"Obj").unwrap()).as_dict().is_some(), "an object reference to something real");
        }
    }
    assert_eq!(ua_claim(&out), None, "part of the tree could not be carried");
}

#[test]
fn combine_gives_a_shallow_use_of_a_value_its_whole_copy() {
    // Attributes first reached through 31 arrays, where they are copied past the depth limit and
    // come out empty, are also what another element names directly: that element's copy is whole.
    let mut objs = tagged_objects("A", "en-US", "H1", Some("pdfuaid:part=\"1\""));
    let deep = format!("{}18 0 R{}", "[".repeat(31), "]".repeat(31));
    objs[10] = format!("<< /Type /StructElem /S /Heading /P 10 0 R /Pg 3 0 R /K 0 /A << /O /Layout /Deep {deep} >> >>");
    objs[11] = "<< /Type /StructElem /S /P /P 10 0 R /Pg 4 0 R /K [0 << /Type /MCR /Pg 4 0 R /MCID 1 >>] /A 18 0 R >>".into();
    objs.push("<< /O /Layout /Placement /Block >>".into()); // 18
    let out = full_roundtrip(&combine(&[("a", &build_tagged(&objs))]).unwrap());
    let attrs = out.resolve(owner_of_content(&out, 1, 1).get(b"A").unwrap()).as_dict().cloned().unwrap();
    assert_eq!(attrs.name(b"Placement"), Some(&b"Block"[..]), "the attributes it names are all there");
    assert_eq!(ua_claim(&out), None, "the deep use lost its copy");
}

#[test]
fn combine_carries_a_sources_suspects_flag_and_drops_the_pdfua_claim() {
    let with_mark_info = |mark_info: &str| {
        let mut objs = tagged_objects("A", "en-US", "H1", Some("pdfuaid:part=\"1\""));
        objs[0] = format!("<< /Type /Catalog /Pages 2 0 R /StructTreeRoot 9 0 R /MarkInfo << {mark_info} >> /Lang (en-US) /Metadata 16 0 R >>");
        build_tagged(&objs)
    };
    let mark_info = |out: &Document| out.resolve(catalog(out).get(b"MarkInfo").unwrap()).as_dict().cloned().unwrap();
    let doubtful = with_mark_info("/Marked true /Suspects true");
    let sound = with_mark_info("/Marked true");
    for sources in [[("a", &doubtful), ("b", &sound)], [("a", &sound), ("b", &doubtful)]] {
        let out = combine(&sources).unwrap();
        assert_eq!(mark_info(&out).get(b"Suspects"), Some(&Object::Bool(true)));
        assert_eq!(ua_claim(&out), None, "doubtful tags are not a PDF/UA file's");
    }
    let out = combine(&[("a", &sound), ("b", &sound)]).unwrap();
    assert!(!mark_info(&out).contains(b"Suspects"));
    assert!(ua_claim(&out).is_some());
}

#[test]
fn combine_says_marked_only_when_a_source_does() {
    let with_mark_info = |p: &str, mark_info: &str| {
        let mut objs = tagged_objects(p, "en-US", "H1", Some("pdfuaid:part=\"1\""));
        objs[0] = format!("<< /Type /Catalog /Pages 2 0 R /StructTreeRoot 9 0 R {mark_info} /Lang (en-US) /Metadata 16 0 R >>");
        build_tagged(&objs)
    };
    let marked = |out: &Document| {
        let mark_info = out.resolve(catalog(out).get(b"MarkInfo").expect("the result is tagged")).as_dict().cloned().unwrap();
        mark_info.get(b"Marked").cloned()
    };
    let (no, none, yes) =
        (with_mark_info("A", "/MarkInfo << /Marked false >>"), with_mark_info("B", ""), with_mark_info("C", "/MarkInfo << /Marked true >>"));
    let out = combine(&[("a", &no)]).unwrap();
    assert_eq!(marked(&out), Some(Object::Bool(false)));
    assert_eq!(ua_claim(&out), None, "tags that are not marked are not a PDF/UA file's");
    assert_eq!(marked(&combine(&[("a", &no), ("b", &none)]).unwrap()), Some(Object::Bool(false)));
    assert_eq!(marked(&combine(&[("a", &no), ("c", &yes)]).unwrap()), Some(Object::Bool(true)));
    let out = combine(&[("c", &yes), ("c2", &yes)]).unwrap();
    assert_eq!(marked(&out), Some(Object::Bool(true)));
    assert!(ua_claim(&out).is_some());
}

#[test]
fn combine_claims_pdfua_only_with_a_title() {
    let titled = |p: &str, title: Option<&str>| {
        let mut objs = tagged_objects(p, "en-US", "H1", Some("pdfuaid:part=\"1\""));
        objs[16] = title.map_or("<< >>".to_string(), |t| format!("<< /Title ({t}) >>"));
        build_tagged(&objs)
    };
    // The first source's title stands for the file; a blank one is none.
    let out = combine(&[("a", &titled("A", Some("A's title"))), ("b", &titled("B", None))]).unwrap();
    assert!(ua_claim(&out).is_some());
    assert_eq!(info(&out, "Title").as_deref(), Some("A's title"));
    assert_eq!(display_doc_title(&out), Some(Object::Bool(true)));
    for first in [None, Some("  ")] {
        let out = combine(&[("a", &titled("A", first)), ("b", &titled("B", Some("B's title")))]).unwrap();
        assert_eq!(ua_claim(&out), None, "no title on the first source: {first:?}");
        assert_eq!(display_doc_title(&out), None);
        assert_eq!(info(&out, "Title"), None, "the title isn't made up from another source's");
    }
}

#[test]
fn combine_makes_no_tree_when_no_source_brings_an_element() {
    // The tagged file's second page has no tags; combined with an untagged file, the result is
    // untagged: no empty tree, no /Marked, and no language of the file.
    let mut objs = tagged_objects("A", "en-US", "H1", Some("pdfuaid:part=\"1\""));
    objs[9] = "<< /Type /StructElem /S /Document /P 9 0 R /K [11 0 R] >>".into();
    let a = build_tagged(&objs);
    let out = full_roundtrip(&combine_selected(&[("a", &a, Some(&[1])), ("b", &doc_b(), None)]).unwrap());
    let cat = catalog(&out);
    assert_eq!(labels(&out), ["A2", "B1", "B2"]);
    assert!(!cat.contains(b"StructTreeRoot") && !cat.contains(b"MarkInfo") && !cat.contains(b"Lang"), "{cat:?}");
    assert!(!page_dict(&out, 0).contains(b"StructParents"));
    assert_eq!(ua_claim(&out), None);
}

#[test]
fn combine_lists_namespaces_written_as_direct_dictionaries() {
    let direct = |p: &str| {
        let mut objs = namespaced_objects_claiming(p, 18, "pdfuaid:part=\"1\"");
        let ns = "<< /Type /Namespace /NS (http://iso.org/pdf2/ssn) >>";
        objs[8] = format!("<< /Type /StructTreeRoot /K 10 0 R /ParentTree 14 0 R /ParentTreeNextKey 3 /IDTree 15 0 R /Namespaces [{ns}] >>");
        for o in &mut objs[9..13] {
            *o = o.replace("/NS 18 0 R", &format!("/NS {ns}"));
        }
        build_tagged(&objs)
    };
    let out = full_roundtrip(&combine(&[("a", &direct("A")), ("b", &direct("B"))]).unwrap());
    let root = tree_root(&out).unwrap();
    let listed: HashSet<ObjRef> =
        out.resolve(root.get(b"Namespaces").expect("/Namespaces")).as_array().unwrap().iter().filter_map(Object::as_ref).collect();
    assert!(!listed.is_empty() && listed.len() <= 2, "one namespace for each source's equal dictionaries: {}", listed.len());
    for e in all_elements(&out) {
        let ns = e.get(b"NS").and_then(Object::as_ref).expect("an element's namespace is an object the root lists");
        assert!(listed.contains(&ns), "{:?}", e.name(b"S"));
    }
    assert!(ua_claim(&out).is_some(), "a standard namespace written directly is still one");
}

#[test]
fn combine_clears_parent_tree_keys_off_streams_an_element_names() {
    // An attribute stream the source numbered 0, as it did its first page: the key means nothing
    // in the result, where 0 is a page's.
    let mut objs = tagged_objects("A", "en-US", "H1", None);
    objs[10] = "<< /Type /StructElem /S /Heading /P 10 0 R /Pg 3 0 R /K 0 /A << /O /Layout /Blob 18 0 R /Annot 19 0 R >> >>".into();
    objs.push("<< /Length 0 /StructParents 0 /StructParent 2 >>\nstream\n\nendstream".into()); // 18
    objs.push("<< /Type /Annot /Subtype /Text /Rect [0 0 5 5] /StructParent 2 >>".into()); // 19
    let out = full_roundtrip(&combine(&[("a", &build_tagged(&objs))]).unwrap());
    let attrs = out.resolve(owner_of_content(&out, 0, 0).get(b"A").unwrap()).as_dict().cloned().unwrap();
    let Object::Stream(blob) = &*out.resolve(attrs.get(b"Blob").unwrap()) else { panic!("the stream is carried") };
    assert!(!blob.dict.contains(b"StructParents") && !blob.dict.contains(b"StructParent"));
    let annot = out.resolve(attrs.get(b"Annot").unwrap()).as_dict().cloned().unwrap();
    assert!(!annot.contains(b"StructParent"));
    assert_eq!(page_dict(&out, 0).get(b"StructParents").and_then(Object::as_int), Some(0), "the page keeps its own key");
}

#[test]
fn combine_of_some_pages_leaves_out_the_files_an_element_names() {
    // A paragraph names an attached file, by its associated files and through its attributes.
    let mut objs = tagged_objects("A", "en-US", "H1", None);
    objs[11] =
        "<< /Type /StructElem /S /P /P 10 0 R /Pg 4 0 R /K [0 << /Type /MCR /Pg 4 0 R /MCID 1 >>] /AF [18 0 R] /A << /O /Layout /File 18 0 R >> >>"
            .into();
    objs.push("<< /Type /Filespec /F (a.txt) /UF (a.txt) /EF << /F 19 0 R >> >>".into()); // 18
    objs.push("<< /Type /EmbeddedFile /Length 5 >>\nstream\nhello\nendstream".into()); // 19
    let a = build_tagged(&objs);
    let paragraph = |out: &Document, page| owner_of_content(out, page, 1);
    // All of its pages: the file comes with them.
    let whole = combine(&[("a", &a)]).unwrap();
    let held = paragraph(&whole, 1);
    assert!(held.contains(b"AF"));
    let attrs = whole.resolve(held.get(b"A").unwrap()).as_dict().cloned().unwrap();
    assert!(whole.resolve(attrs.get(b"File").unwrap()).as_dict().is_some_and(|f| f.contains(b"EF")));
    // Some of them: it stays out, as the file's other attachments do.
    let part = combine_selected(&[("a", &a, Some(&[1]))]).unwrap();
    let held = paragraph(&part, 0);
    assert!(!held.contains(b"AF"));
    let attrs = part.resolve(held.get(b"A").unwrap()).as_dict().cloned().unwrap();
    assert_eq!(part.resolve(attrs.get(b"File").unwrap()).as_ref(), &Object::Null);
}

#[test]
fn combine_keeps_an_inline_file_spec_only_with_the_whole_source() {
    // #11225: only the inline file specification identifies the untyped stream as an attachment.
    let mut objs = tagged_objects("A", "en-US", "H1", None);
    objs[10] = "<< /Type /StructElem /S /Heading /P 10 0 R /Pg 3 0 R /K 0 \
        /A << /O /Layout /File << /Type /Filespec /F (note.txt) /EF << /F 18 0 R >> >> >> >>"
        .into();
    objs.push("<< /Length 5 >>\nstream\nhello\nendstream".into());
    let src = build_tagged(&objs);
    let file = |doc: &Document| {
        let heading = owner_of_content(doc, 0, 0);
        let attrs = doc.resolve(heading.get(b"A").unwrap());
        attrs.as_dict().unwrap().get(b"File").cloned().unwrap()
    };

    let whole = full_roundtrip(&combine(&[("a", &src)]).unwrap());
    let spec = file(&whole);
    let files = spec.as_dict().unwrap().get(b"EF").and_then(Object::as_dict).unwrap();
    let Object::Stream(stream) = &*whole.resolve(files.get(b"F").unwrap()) else { panic!("missing attachment") };
    assert_eq!(stream.decoded().unwrap(), b"hello");

    let part = full_roundtrip(&combine_selected(&[("a", &src, Some(&[0]))]).unwrap());
    assert_eq!(file(&part), Object::Null);
}

/// [`tagged_objects`] whose XMP packet is `description`'s (an `rdf:Description` element).
fn with_xmp_description(description: &str) -> Document {
    let mut objs = tagged_objects("A", "en-US", "H1", Some(""));
    let xmp = format!(
        "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">{description}</rdf:RDF></x:xmpmeta>"
    );
    objs[15] = format!("<< /Type /Metadata /Subtype /XML /Length {} >>\nstream\n{xmp}\nendstream", xmp.len());
    build_tagged(&objs)
}

/// [`tagged_objects`] claiming PDF/UA-1, with a layer (object 18) that its second page uses, and
/// `config` as its default configuration's entries.
fn layered_objects(p: &str, config: &str) -> Vec<String> {
    let mut objs = tagged_objects(p, "en-US", "H1", Some("pdfuaid:part=\"1\""));
    objs[0] = objs[0].replace("/MarkInfo", &format!("/OCProperties << /OCGs [18 0 R] /D << /OFF [18 0 R] {config} >> >> /MarkInfo"));
    objs[3] =
        "<< /Type /Page /Parent 2 0 R /Contents 6 0 R /Resources << /Font << /F1 7 0 R >> /Properties << /L1 18 0 R >> >> /StructParents 1 >>".into();
    objs.push("<< /Type /OCG /Name (Marks) >>".into()); // 18
    objs
}

#[test]
fn combine_names_the_default_layer_configuration_and_keeps_the_pdfua_claim() {
    let config_name = |doc: &Document| {
        let props = doc.resolve(catalog(doc).get(b"OCProperties").expect("layers")).as_dict().cloned().unwrap();
        let config = doc.resolve(props.get(b"D").unwrap()).as_dict().cloned().unwrap();
        config.get(b"Name").and_then(|n| n.as_string()).map(|s| s.to_text())
    };
    // The source's configuration has none: the result's has one, and the claim stands.
    let (a, b) = (build_tagged(&layered_objects("A", "")), build_tagged(&layered_objects("B", "")));
    let out = full_roundtrip(&combine(&[("a", &a), ("b", &b)]).unwrap());
    assert!(config_name(&out).is_some_and(|n| !n.trim().is_empty()));
    assert!(ua_claim(&out).is_some_and(|x| x.contains("<pdfuaid:part>1</pdfuaid:part>")));
    // The source's own name is kept, and a blank one is replaced.
    let named = build_tagged(&layered_objects("A", "/Name (Reading layers)"));
    assert_eq!(config_name(&full_roundtrip(&combine(&[("a", &named), ("b", &b)]).unwrap())).as_deref(), Some("Reading layers"));
    let blank = build_tagged(&layered_objects("A", "/Name ()"));
    assert!(config_name(&full_roundtrip(&combine(&[("a", &blank)]).unwrap())).is_some_and(|n| !n.is_empty()));
}

#[test]
fn page_edits_remove_only_the_pdfua_identification() {
    let description = r#"<rdf:Description rdf:about="" xmlns:ua="http://www.aiim.org/pdfua/ns/id/"
        xmlns:pdfaid="http://www.aiim.org/pdfa/ns/id/" xmlns:pdfxid="http://www.npes.org/pdfx/ns/id/"
        pdfaid:part="2" pdfxid:GTS_PDFXVersion="PDF/X-4" ua:part = '2'><ua:rev>2024</ua:rev></rdf:Description>"#;
    let stripped = description.replace(" ua:part = '2'", "").replace("<ua:rev>2024</ua:rev>", "");
    let expected = xmp_text(&with_xmp_description(&stripped)).unwrap();
    let src = doc_tagged("B", "en-US", "H1", true);
    for action in ["insert", "import", "duplicate", "replace", "move", "reverse"] {
        let mut doc = with_xmp_description(description);
        match action {
            "insert" => {
                insert_file_pages(&mut doc, &src, "B", &[0], 1, FieldConflicts::Rename).unwrap();
            }
            "import" => {
                import_pages(&mut doc, &src, &[0], 1).unwrap();
            }
            "duplicate" => duplicate_pages(&mut doc, &[0], None).unwrap(),
            "replace" => replace_pages(&mut doc, &[0], &src, &[1]).unwrap(),
            "move" => move_pages(&mut doc, &[1], 0).unwrap(),
            _ => reverse_pages(&mut doc, &[0, 1]).unwrap(),
        }
        assert_eq!(xmp_text(&doc).unwrap(), expected, "{action}");
        reverse_pages(&mut doc, &[0, 1]).unwrap();
        assert_eq!(doc.repair_log().iter().filter(|s| s.contains("PDF/UA")).count(), 1, "{action}");
    }
}

#[test]
fn page_edits_remove_pdfua_elements_with_attributes_or_spaces() {
    let ns = "http://www.aiim.org/pdfua/ns/id/";
    for claim in [
        format!(r#"<ua:part xmlns:ua="{ns}">1</ua:part>"#),
        "<ua:part >1</ua:part >".to_owned(),
        format!(r#"<ua:part>2</ua:part><ua:rev xmlns:ua="{ns}">2024</ua:rev>"#),
    ] {
        let description = format!(r#"<rdf:Description xmlns:ua="{ns}">{claim}</rdf:Description>"#);
        let mut doc = with_xmp_description(&description);
        reverse_pages(&mut doc, &[0, 1]).unwrap();
        assert_eq!(xmp_text(&doc), xmp_text(&with_xmp_description(&description.replace(&claim, ""))), "{claim}");
        assert_eq!(doc.repair_log().iter().filter(|s| s.contains("PDF/UA")).count(), 1);
    }
}

#[test]
fn page_edits_ignore_a_quoted_part_two_beside_a_real_part_one() {
    let description = r#"<rdf:Description xmlns:u="http://www.aiim.org/pdfua/ns/id/" xmlns:dc="http://purl.org/dc/elements/1.1/">
        <dc:description>example u:part="2"</dc:description><u:part>1</u:part></rdf:Description>"#;
    let mut doc = with_xmp_description(description);
    reverse_pages(&mut doc, &[0, 1]).unwrap();
    let expected = with_xmp_description(&description.replace("<u:part>1</u:part>", ""));
    assert_eq!(xmp_text(&doc), xmp_text(&expected));
    assert_eq!(doc.repair_log().iter().filter(|s| s.contains("PDF/UA")).count(), 1);
}

#[test]
fn page_edits_keep_a_revision_beside_a_quoted_part_one() {
    let mut doc = with_xmp_description(
        r#"<rdf:Description xmlns:u="http://www.aiim.org/pdfua/ns/id/" xmlns:dc="http://purl.org/dc/elements/1.1/">
        <dc:description>example u:part="1"</dc:description><u:rev>2014</u:rev></rdf:Description>"#,
    );
    let original = xmp_stream(&doc).unwrap();
    let log = doc.repair_log().to_vec();
    reverse_pages(&mut doc, &[0, 1]).unwrap();
    assert_eq!(xmp_stream(&doc).unwrap().raw, original.raw);
    assert_eq!(doc.repair_log(), log);
}

#[test]
fn page_edits_keep_literal_examples_of_pdfua_metadata() {
    let description = r#"<rdf:Description xmlns:ua="http://www.aiim.org/pdfua/ns/id/" xmlns:dc="http://purl.org/dc/elements/1.1/">
        <!-- <ua:part>1</ua:part> -->
        <dc:description><![CDATA[<ua:part>1</ua:part>]]></dc:description>
    </rdf:Description>"#;
    for claim in ["", r#" ua:part="1""#] {
        let mut doc = with_xmp_description(&description.replace("<rdf:Description", &format!("<rdf:Description{claim}")));
        reverse_pages(&mut doc, &[0, 1]).unwrap();
        assert_eq!(xmp_text(&doc), xmp_text(&with_xmp_description(description)));
        assert_eq!(doc.repair_log().iter().any(|s| s.contains("PDF/UA")), !claim.is_empty());
    }
}

fn check_split_part(part: &str, rev: &str) {
    let ns = "http://www.aiim.org/pdfua/ns/id/";
    let mut doc = with_xmp_description(&format!(
        r#"<rdf:Description xmlns:ua="{ns}" xmlns:other="{ns}"{rev}><other:part>{part}</other:part></rdf:Description>"#
    ));
    let original = xmp_stream(&doc).unwrap();
    let log = doc.repair_log().to_vec();
    reverse_pages(&mut doc, &[0, 1]).unwrap();
    assert_eq!(doc.repair_log(), log);
    assert_eq!(xmp_stream(&doc).unwrap().raw, original.raw);
}

#[test]
fn page_edits_keep_split_part_one_with_its_revision() {
    check_split_part("1<!--comment-->", r#" ua:rev="2014""#);
}

#[test]
fn page_edits_keep_split_part_two_with_its_revision() {
    check_split_part("<!--comment-->2", r#" ua:rev="2024""#);
}

#[test]
fn page_edits_keep_split_part_without_a_revision() {
    check_split_part("1<!--comment-->", "");
}

#[test]
fn page_edits_remove_the_part_even_when_the_revision_is_split() {
    let description = r#"<rdf:Description xmlns:ua="http://www.aiim.org/pdfua/ns/id/" ua:part="2">
        <ua:rev>20<!--comment-->24</ua:rev></rdf:Description>"#;
    let mut doc = with_xmp_description(description);
    let expected = xmp_text(&doc).unwrap().replace(r#" ua:part="2""#, "");
    reverse_pages(&mut doc, &[0, 1]).unwrap();
    assert_eq!(xmp_text(&doc).unwrap(), expected);
    assert_eq!(doc.repair_log().iter().filter(|s| s.contains("PDF/UA")).count(), 1);
}

#[test]
fn page_edits_keep_pdfua_on_noop_and_do_not_require_readable_metadata() {
    let mut doc = doc_tagged("A", "en-US", "H1", true);
    let original = xmp_text(&doc);
    move_pages(&mut doc, &[1], 1).unwrap();
    insert_blank_page(&mut doc, 1, 300.0, 400.0).unwrap();
    assert!(reverse_pages(&mut doc, &[0, 9]).is_err());
    assert_eq!(xmp_text(&doc), original);
    assert!(!doc.repair_log().iter().any(|s| s.contains("PDF/UA")));

    let mut untagged = doc_with_xmp(original.as_ref().unwrap().as_bytes());
    insert_blank_page(&mut untagged, 0, 300.0, 400.0).unwrap();
    reverse_pages(&mut untagged, &[0, 1]).unwrap();
    assert_eq!(xmp_text(&untagged), original);

    let mut no_claim = doc_tagged("A", "en-US", "H1", false);
    reverse_pages(&mut no_claim, &[0, 1]).unwrap();
    assert!(xmp_text(&no_claim).is_none());
    let mut objects = tagged_objects("A", "en-US", "H1", Some("pdfuaid:part=\"1\""));
    for packet in ["bad XMP", r#"<rdf:RDF xmlns:pdfuaid="urn:unrelated" pdfuaid:part="1"></rdf:RDF>"#] {
        objects[15] = format!("<< /Length {} >>\nstream\n{packet}\nendstream", packet.len());
        let mut doc = build_tagged(&objects);
        reverse_pages(&mut doc, &[0, 1]).unwrap();
        assert_eq!(xmp_text(&doc).unwrap(), packet);
        assert!(!doc.repair_log().iter().any(|s| s.contains("PDF/UA")));
    }
}

#[test]
fn combine_reads_the_pdfua_declaration_by_its_namespace() {
    let ns = "http://www.aiim.org/pdfua/ns/id/";
    // Another prefix bound to the PDF/UA namespace, as an attribute or as an element.
    let attribute = with_xmp_description(&format!("<rdf:Description rdf:about=\"\" xmlns:ua=\"{ns}\" ua:part=\"1\"/>"));
    let element = with_xmp_description(&format!("<rdf:Description rdf:about=\"\" xmlns:u=\"{ns}\"><u:part>1</u:part></rdf:Description>"));
    for source in [&attribute, &element] {
        let xmp = ua_claim(&combine(&[("a", source)]).unwrap()).expect("the declaration is read by its namespace");
        assert!(xmp.contains("<pdfuaid:part>1</pdfuaid:part>"), "{xmp}");
    }
    // The prefix `pdfuaid` bound to another namespace, or to none, declares nothing of PDF/UA.
    let other = with_xmp_description("<rdf:Description rdf:about=\"\" xmlns:pdfuaid=\"http://example.com/other/\" pdfuaid:part=\"1\"/>");
    let unbound = with_xmp_description("<rdf:Description rdf:about=\"\" pdfuaid:part=\"1\"/>");
    // Text in a comment is not a property.
    let comment = with_xmp_description(&format!("<!-- <rdf:Description xmlns:pdfuaid=\"{ns}\" pdfuaid:part=\"1\"/> -->"));
    for source in [&other, &unbound, &comment] {
        assert_eq!(ua_claim(&combine(&[("a", source)]).unwrap()), None);
    }
    // A revision under its own prefix counts with the part.
    let two = with_xmp_description(&format!("<rdf:Description rdf:about=\"\" xmlns:ua=\"{ns}\" ua:part=\"1\" ua:rev=\"2014\"/>"));
    let xmp = ua_claim(&combine(&[("a", &two)]).unwrap()).expect("a PDF/UA-1 claim");
    assert!(xmp.contains("<pdfuaid:rev>2014</pdfuaid:rev>"), "{xmp}");
}
