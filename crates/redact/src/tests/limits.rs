//! Work and memory stay bounded by what the page declares, whatever the file holds.

use super::*;

/// A half-covered 4×1 grey image whose Flate data decodes to `decoded`.
fn half_covered_image(decoded: &[u8]) -> Report {
    let dict = "/Type /XObject /Subtype /Image /Width 4 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8";
    let mut doc = one_page(b"q 40 0 0 10 100 100 cm /Im Do Q", "/XObject << /Im 7 0 R >>", vec![stream(dict, b"")]);
    let Object::Stream(s) = &*doc.get(ObjRef::new(7, 0)) else { panic!() };
    doc.set(ObjRef::new(7, 0), Object::Stream(Stream::flate(s.dict.clone(), decoded)));
    mark(&mut doc, 0, &[[95.0, 95.0, 120.0, 115.0]], "");
    apply(&mut doc, None).unwrap()
}

#[test]
fn an_image_decoding_far_past_its_raster_is_removed_without_decoding_it_all() {
    let r = half_covered_image(&[255; 4]);
    assert_eq!((r.images_removed, r.images_cleared), (0, 1), "{r:?}");
    // 4 bytes of raster, then 4 MiB the image never uses: decoding stops at a bound derived from
    // the raster, and the image goes whole.
    let mut bomb = vec![255; 4];
    bomb.resize(4 << 20, 0);
    let r = half_covered_image(&bomb);
    assert_eq!((r.images_removed, r.images_cleared), (1, 0), "{r:?}");
}

#[test]
fn an_image_whose_pixel_count_overflows_is_removed() {
    // 2^32 × 2^32 pixels is 2^64, one past the largest `u64`; 2^33 × 2^31 and 2^40 × 2^40 too.
    for (w, h) in [(1u64 << 32, 1u64 << 32), (1 << 33, 1 << 31), (1 << 40, 1 << 40)] {
        let dict = format!("/Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace /DeviceGray /BitsPerComponent 8");
        let mut doc = one_page(b"q 40 0 0 10 100 100 cm /Im Do Q", "/XObject << /Im 7 0 R >>", vec![stream(&dict, b"")]);
        mark(&mut doc, 0, &[[95.0, 95.0, 120.0, 115.0]], "");
        let r = apply(&mut doc, None).unwrap();
        assert_eq!((r.images_removed, r.images_cleared), (1, 0), "{w}×{h}: {r:?}");
    }
}

/// Marked content nested `depth` deep, each level with its own MCID, around `depth` drawing
/// operators.
fn nested_marked_content(depth: usize) -> Vec<u8> {
    let mut data = Vec::new();
    for id in 0..depth {
        data.extend_from_slice(format!("/P <</MCID {id}>> BDC\n").as_bytes());
    }
    data.extend(b"0 0 1 1 re f\n".repeat(depth));
    data.extend(b"EMC\n".repeat(depth));
    data
}

#[test]
fn comparing_deeply_nested_marked_content_holds_each_operator_once() {
    let doc = one_page(b"", "", vec![]);
    let data = nested_marked_content(2000);
    let held = tags::retained_for_comparison(&doc, &Dict::new(), &data);
    assert!(held <= 2 * data.len(), "{held} bytes held for {} bytes of content", data.len());
}

#[test]
fn a_change_inside_nested_marked_content_touches_every_enclosing_mcid() {
    let doc = one_page(b"", "", vec![]);
    let before = b"/P <</MCID 0>> BDC /P <</MCID 1>> BDC BT (A) Tj ET EMC 0 0 1 1 re f EMC /P <</MCID 2>> BDC BT (B) Tj ET EMC";
    let after = b"/P <</MCID 0>> BDC /P <</MCID 1>> BDC BT ET EMC 0 0 1 1 re f EMC /P <</MCID 2>> BDC BT (B) Tj ET EMC";
    let (changed, empty) = tags::touched(&doc, &Dict::new(), before, after);
    assert_eq!(changed, HashSet::from([0, 1]));
    assert_eq!(empty, HashSet::from([1]));
}

/// The hidden-information scan read the whole page tree again for every page: 20 000 pages cost
/// 400 million page visits. It reads the tree once per pass now.
#[test]
fn a_scan_of_many_pages_reads_the_page_tree_once() {
    use crate::sanitize::{Hidden, scan};
    const N: usize = 20_000;
    let kids: String = (0..N).map(|i| format!("{} 0 R ", 4 + i)).collect();
    let mut objs = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        format!("<< /Type /Pages /Kids [{kids}] /Count {N} /MediaBox [0 0 300 300] >>").into_bytes(),
        stream("", b"BT 3 Tr (x) Tj ET"),
    ];
    objs.extend((0..N).map(|_| b"<< /Type /Page /Parent 2 0 R /Contents 3 0 R >>".to_vec()));
    let doc = pdf(objs);
    let started = std::time::Instant::now();
    let counts: HashMap<Hidden, usize> = scan(&doc).into_iter().collect();
    assert_eq!(counts[&Hidden::HiddenText], N, "one invisible glyph on every page");
    assert!(started.elapsed() < std::time::Duration::from_secs(60), "{:?}", started.elapsed());
}

/// 500 elements share one `/K` array of 500 marked-content references that name an old content
/// stream and no page, so each has the page of the element it is read under: 250,000 readings
/// for some hundred objects. Past the walk's limit it is refused (#10953).
#[test]
fn the_search_for_old_content_streams_is_bounded_when_elements_share_their_kids() {
    const N: usize = 500;
    let dict = |entries: &[(&str, Object)]| Object::Dict(entries.iter().map(|(k, v)| (k.as_bytes().to_vec(), v.clone())).collect());
    let mut doc = one_page(b"", "", vec![]);
    let page = pdfcraft_model::pages(&doc)[0].obj;
    let old = doc.add(Object::Stream(Stream::flate(Dict::new(), b"")));
    let reference = doc.add(dict(&[("Type", Object::name("MCR")), ("Stm", Object::Ref(old)), ("MCID", Object::Int(0))]));
    let shared = doc.add(Object::Array(vec![Object::Ref(reference); N]));
    let element = dict(&[("S", Object::name("P")), ("Pg", Object::Ref(page)), ("K", Object::Ref(shared))]);
    let elements = (0..N).map(|_| Object::Ref(doc.add(element.clone()))).collect();
    let root = doc.add(dict(&[("Type", Object::name("StructTreeRoot")), ("K", Object::Array(elements))]));
    doc.update_dict(doc.root().unwrap(), |d| d.set(b"StructTreeRoot".to_vec(), Object::Ref(root))).unwrap();
    let (reachable, pages) = (pdfcraft_cos::reachable_objects(&doc).unwrap(), HashSet::from([page.num]));
    let find = |limit| crate::old_contents::find_within(&doc, &reachable, &pages, &HashSet::new(), limit);
    assert!(matches!(find(10_000), Err(RedactError::Tags)));
    assert_eq!(find(100_000).unwrap(), HashSet::from([old.num]), "within the limit it is found");
}
