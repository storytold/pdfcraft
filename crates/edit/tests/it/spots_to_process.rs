//! Spots to process: a chosen spot ink's colours become the CMYK its tint transform gives, in
//! page content, forms, appearances, images, indexed spaces and shadings, and what can't be
//! converted or loses its overprint is reported.

use pdfcraft_content::parse;
use pdfcraft_cos::{Document, ObjRef, Object};
use pdfcraft_edit::convert_spots_to_process;
use std::sync::Arc;

/// A document of `objs` (object k is `k + 1 0 obj`; object 1 is the catalog). A `>>stream:`
/// entry is written as a stream holding the text after the colon, with its `/Length`; a
/// `>>hex:` entry holds the bytes the hex digits after the colon give.
fn pdf(objs: &[&str]) -> Document {
    pdf_with_generations(objs, &[])
}

/// [`pdf`] with the header of each object number in `odd` saying generation 1 where the xref says 0.
fn pdf_with_generations(objs: &[&str], odd: &[usize]) -> Document {
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offs = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offs.push(out.len());
        out.extend_from_slice(format!("{} {} obj\n", i + 1, u8::from(odd.contains(&(i + 1)))).as_bytes());
        if let Some((dict, data)) = o.split_once(">>stream:") {
            out.extend_from_slice(format!("{dict} /Length {} >>\nstream\n{data}\nendstream", data.len()).as_bytes());
        } else if let Some((dict, hex)) = o.split_once(">>hex:") {
            let bytes: Vec<u8> = (0..hex.len() / 2).map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap()).collect();
            out.extend_from_slice(format!("{dict} /Length {} >>\nstream\n", bytes.len()).as_bytes());
            out.extend_from_slice(&bytes);
            out.extend_from_slice(b"\nendstream");
        } else {
            out.extend_from_slice(o.as_bytes());
        }
        out.extend_from_slice(b"\nendobj\n");
    }
    let x = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offs {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{x}\n%%EOF\n", objs.len() + 1).as_bytes());
    Document::open(Arc::new(out)).unwrap()
}

const CATALOG: &str = "<< /Type /Catalog /Pages 2 0 R >>";
const PAGES: &str = "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 200] >>";
/// Gold: a Type 4 (PostScript) tint transform, tint t to C 0, M 0.2t, Y t, K 0.
const GOLD_TINT: &str = "<< /FunctionType 4 /Domain [0 1] /Range [0 1 0 1 0 1 0 1] >>stream:{ dup 0 exch 0.2 mul 3 -1 roll 0 }";

fn gold(t: f64) -> [f64; 4] {
    [0.0, 0.2 * t, t, 0.0]
}

fn stream(doc: &Document, r: ObjRef) -> pdfcraft_cos::Stream {
    match &*doc.get(r) {
        Object::Stream(s) => s.clone(),
        _ => panic!("{r} is not a stream"),
    }
}

/// The operands of every `op` operator in stream `r`.
fn operands(doc: &Document, r: ObjRef, op: &str) -> Vec<Vec<f64>> {
    let data = stream(doc, r).decoded().unwrap();
    parse(&data).ops.iter().filter(|o| o.is(op)).map(|o| o.operands.iter().filter_map(Object::as_f64).collect()).collect()
}

fn close(a: &[f64], b: &[f64]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| (x - y).abs() < 0.01)
}

fn r(n: u32) -> ObjRef {
    ObjRef::new(n, 0)
}

/// One page whose resources are `resources` and whose content (object 4) is `content`; object 5
/// is the Gold tint transform, then `more`.
fn page(resources: &str, content: &str, more: &[&str]) -> Document {
    let page = format!("<< /Type /Page /Parent 2 0 R /Resources << {resources} >> /Contents 4 0 R >>");
    let content = format!("<< >>stream:{content}");
    let mut objs = vec![CATALOG, PAGES, &page, &content, GOLD_TINT];
    objs.extend_from_slice(more);
    pdf(&objs)
}

/// The page's `/Resources /<category> /<name>` entry, an array.
fn space(doc: &Document, category: &[u8], name: &[u8]) -> Vec<Object> {
    let page = doc.get(r(3));
    let res = page.as_dict().and_then(|d| d.get(b"Resources")).and_then(Object::as_dict).and_then(|d| d.get(category)).and_then(Object::as_dict);
    res.and_then(|d| d.get(name)).and_then(Object::as_array).unwrap().clone()
}

const GOLD_SPACE: &str = "/ColorSpace << /G [/Separation /Gold /DeviceCMYK 5 0 R] >>";

#[test]
fn a_spot_colour_becomes_the_cmyk_its_tint_transform_gives() {
    let mut doc = page(GOLD_SPACE, "/G cs 0.5 scn 0 0 10 10 re f /G CS 0 0 m 9 9 l S", &[]);
    let done = convert_spots_to_process(&mut doc, &["Gold".into()]).unwrap();
    assert_eq!((done.spaces, done.refused.len()), (1, 0), "{done:?}");
    assert!(close(operands(&doc, r(4), "k").last().unwrap(), &gold(0.5)), "the fill: {:?}", operands(&doc, r(4), "k"));
    assert!(close(&operands(&doc, r(4), "K")[0], &gold(1.0)), "CS alone gives the initial colour, every tint 1");
    assert!(operands(&doc, r(4), "scn").is_empty() && operands(&doc, r(4), "cs").is_empty(), "no spot operator is left");
    assert_eq!(space(&doc, b"ColorSpace", b"G")[0].as_name(), Some(&b"Separation"[..]), "the space itself stays, for anything not reached");
}

#[test]
fn the_report_lists_the_chosen_inks_actually_converted() {
    let spaces = "/ColorSpace << /G [/Separation /Gold /DeviceCMYK 5 0 R] /S [/Separation /Silver /DeviceCMYK 5 0 R] >>";
    let mut doc = page(spaces, "/G cs 0.5 scn 0 0 10 10 re f", &[]);
    let done = convert_spots_to_process(&mut doc, &["Gold".into(), "Silver".into()]).unwrap();
    assert_eq!(done.inks, vec!["Gold".to_owned()], "Silver is chosen but no colour of it is set: {done:?}");
}

#[test]
fn an_ink_selected_but_never_painted_counts_as_converted_because_its_colour_setting_was() {
    let spaces = "/ColorSpace << /G [/Separation /Gold /DeviceCMYK 5 0 R] /S [/Separation /Silver /DeviceCMYK 5 0 R] >>";
    let mut doc = page(spaces, "q /S cs 1 scn Q /G cs 1 scn 0 0 10 10 re f", &[]);
    let done = convert_spots_to_process(&mut doc, &["Gold".into(), "Silver".into()]).unwrap();
    assert_eq!(done.inks, vec!["Gold".to_owned(), "Silver".to_owned()], "the selection of Silver was rewritten: {done:?}");
    assert!(operands(&doc, r(4), "cs").is_empty() && operands(&doc, r(4), "scn").is_empty(), "no spot operator is left, painted or not");
}

#[test]
fn a_stroke_space_selected_alone_counts_its_ink_too() {
    let mut doc = page(GOLD_SPACE, "/G CS", &[]);
    let done = convert_spots_to_process(&mut doc, &["Gold".into()]).unwrap();
    assert_eq!(done.inks, vec!["Gold".to_owned()], "{done:?}");
}

#[test]
fn a_devicen_that_also_names_a_spot_not_chosen_is_left_and_reported() {
    let more = ["<< /FunctionType 4 /Domain [0 1 0 1] /Range [0 1 0 1 0 1 0 1] >>stream:{ 0 0 }"];
    let mut doc = page("/ColorSpace << /N [/DeviceN [/Gold /Silver] /DeviceCMYK 6 0 R] >>", "/N cs 0.5 0.5 scn 0 0 10 10 re f", &more);
    let before = stream(&doc, r(4)).decoded().unwrap();
    let done = convert_spots_to_process(&mut doc, &["Gold".into()]).unwrap();
    assert!(done.inks.is_empty(), "a refused space converts no ink: {done:?}");
    assert_eq!(done.converted(), 0, "{done:?}");
    assert!(done.refused.iter().any(|x| x.ink == "Gold" && x.reason.contains("Silver")), "{:?}", done.refused);
    assert_eq!(stream(&doc, r(4)).decoded().unwrap(), before, "the content is unchanged");
    let all = convert_spots_to_process(&mut doc, &[]).unwrap();
    assert!(all.paints >= 2 && all.refused.is_empty(), "choosing every spot converts it: {all:?}");
}

#[test]
fn a_spot_whose_alternate_is_not_cmyk_is_refused() {
    let more = ["<< /FunctionType 2 /Domain [0 1] /C0 [1 1 1] /C1 [1 0.8 0] /N 1 >>"];
    let mut doc = page("/ColorSpace << /G [/Separation /Gold /DeviceRGB 6 0 R] >>", "/G cs 1 scn 0 0 10 10 re f", &more);
    let done = convert_spots_to_process(&mut doc, &[]).unwrap();
    assert_eq!(done.converted(), 0);
    assert!(done.refused.iter().any(|x| x.reason.contains("DeviceCMYK")), "{:?}", done.refused);
    assert!(operands(&doc, r(4), "k").is_empty());
}

#[test]
fn a_form_is_converted_under_the_colour_its_caller_set() {
    let more = ["<< /Type /XObject /Subtype /Form /BBox [0 0 10 10] >>stream:0.25 scn 0 0 10 10 re f"];
    let mut doc = page(&format!("{GOLD_SPACE} /XObject << /F 6 0 R >>"), "/G cs /F Do", &more);
    convert_spots_to_process(&mut doc, &["Gold".into()]).unwrap();
    let form = operands(&doc, r(6), "k");
    assert!(form.len() == 1 && close(&form[0], &gold(0.25)), "the form's scn is read in the caller's space: {form:?}");
}

#[test]
fn a_comment_appearance_is_converted() {
    let page = "<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Annots [6 0 R] >>";
    let mut doc = pdf(&[
        CATALOG,
        PAGES,
        page,
        "<< >>stream:",
        GOLD_TINT,
        "<< /Type /Annot /Subtype /Square /Rect [0 0 10 10] /AP << /N 7 0 R >> >>",
        "<< /Type /XObject /Subtype /Form /BBox [0 0 10 10] /Resources << /ColorSpace << /G [/Separation /Gold /DeviceCMYK 5 0 R] >> >> >>stream:/G cs 0.5 scn 0 0 10 10 re f",
    ]);
    let done = convert_spots_to_process(&mut doc, &["Gold".into()]).unwrap();
    assert!(done.paints >= 2, "{done:?}");
    assert!(close(operands(&doc, r(7), "k").last().unwrap(), &gold(0.5)));
}

#[test]
fn overprint_on_a_converted_ink_is_reported_in_either_mode() {
    let gs = |opm: u8| format!("{GOLD_SPACE} /ExtGState << /O << /OP true /OPM {opm} >> >>");
    for opm in [0, 1] {
        let mut fill = page(&gs(opm), "/O gs /G cs 1 scn 0 0 10 10 re f", &[]);
        let done = convert_spots_to_process(&mut fill, &[]).unwrap();
        assert_eq!(done.overprint_changed, vec![r(4)], "mode {opm}: the CMYK fill now replaces process plates");
        let mut stroke = page(&gs(opm), "/O gs /G CS 1 SCN 0 0 10 10 re S", &[]);
        let done = convert_spots_to_process(&mut stroke, &[]).unwrap();
        assert_eq!(done.overprint_changed, vec![r(4)], "mode {opm}: and so does the stroke");
    }
    let mut plain = page(GOLD_SPACE, "/G cs 1 scn 0 0 10 10 re f", &[]);
    let done = convert_spots_to_process(&mut plain, &[]).unwrap();
    assert!(done.overprint_changed.is_empty() && done.paints > 0, "without overprint nothing is reported: {done:?}");
}

#[test]
fn a_form_drawn_twice_counts_its_paints_once() {
    let more = ["<< /Type /XObject /Subtype /Form /BBox [0 0 10 10] >>stream:0.25 scn 0 0 10 10 re f"];
    let mut once = page(&format!("{GOLD_SPACE} /XObject << /F 6 0 R >>"), "/G cs /F Do", &more);
    let one = convert_spots_to_process(&mut once, &["Gold".into()]).unwrap();
    let mut twice = page(&format!("{GOLD_SPACE} /XObject << /F 6 0 R >>"), "/G cs /F Do /F Do", &more);
    let two = convert_spots_to_process(&mut twice, &["Gold".into()]).unwrap();
    assert_eq!(one.paints, two.paints, "the form is one stream, rewritten once: {one:?} {two:?}");
}

#[test]
fn an_image_decode_array_is_applied_before_the_tint_transform() {
    let more = [
        "<< /Type /XObject /Subtype /Image /Width 2 /Height 1 /BitsPerComponent 8 /Decode [1 0] /ColorSpace [/Separation /Gold /DeviceCMYK 5 0 R] >>hex:00FF",
    ];
    let mut doc = page("/XObject << /I 6 0 R >>", "/I Do", &more);
    let done = convert_spots_to_process(&mut doc, &["Gold".into()]).unwrap();
    assert_eq!(done.images, 1, "{done:?}");
    let s = stream(&doc, r(6));
    assert!(s.dict.get(b"Decode").is_none(), "the written samples need no Decode");
    let px: Vec<f64> = s.decoded().unwrap().iter().map(|b| f64::from(*b) / 255.0).collect();
    assert!(close(&px[..4], &gold(1.0)) && close(&px[4..], &gold(0.0)), "Decode [1 0] inverts the tints: {px:?}");
}

#[test]
fn a_shading_with_an_empty_domain_is_refused() {
    let sh = "/Shading << /S << /ShadingType 2 /Coords [0 0 10 0] /Domain [1 1] /ColorSpace [/Separation /Gold /DeviceCMYK 5 0 R] /Function << /FunctionType 2 /Domain [0 1] /C0 [0] /C1 [1] /N 1 >> >> >>";
    let mut doc = page(sh, "/S sh", &[]);
    let done = convert_spots_to_process(&mut doc, &[]).unwrap();
    assert_eq!(done.shadings, 0, "{done:?}");
    assert!(done.refused.iter().any(|f| f.reason.contains("domain")), "{done:?}");
}

#[test]
fn an_image_in_the_spot_becomes_cmyk_samples() {
    let more =
        ["<< /Type /XObject /Subtype /Image /Width 2 /Height 1 /BitsPerComponent 8 /ColorSpace [/Separation /Gold /DeviceCMYK 5 0 R] >>hex:00FF"];
    let mut doc = page("/XObject << /I 6 0 R >>", "/I Do", &more);
    let done = convert_spots_to_process(&mut doc, &["Gold".into()]).unwrap();
    assert_eq!(done.images, 1, "{done:?}");
    let s = stream(&doc, r(6));
    assert_eq!(s.dict.name(b"ColorSpace"), Some(&b"DeviceCMYK"[..]));
    let px: Vec<f64> = s.decoded().unwrap().iter().map(|b| f64::from(*b) / 255.0).collect();
    assert!(close(&px[..4], &gold(0.0)) && close(&px[4..], &gold(1.0)), "each sample through the tint transform: {px:?}");
}

#[test]
fn an_indexed_space_over_the_spot_gets_a_cmyk_lookup_table() {
    let mut doc = page("/ColorSpace << /X [/Indexed [/Separation /Gold /DeviceCMYK 5 0 R] 1 <80FF>] >>", "/X cs 1 sc 0 0 10 10 re f", &[]);
    let done = convert_spots_to_process(&mut doc, &[]).unwrap();
    assert_eq!(done.lookups, 1, "{done:?}");
    let space = space(&doc, b"ColorSpace", b"X");
    assert_eq!(space[1].as_name(), Some(&b"DeviceCMYK"[..]));
    let table: Vec<f64> = space[3].as_string().unwrap().bytes.iter().map(|b| f64::from(*b) / 255.0).collect();
    assert!(close(&table[..4], &gold(128.0 / 255.0)) && close(&table[4..], &gold(1.0)), "{table:?}");
    assert_eq!(operands(&doc, r(4), "sc"), vec![vec![1.0]], "an index stays an index");
}

#[test]
fn an_axial_shading_in_the_spot_is_resampled_in_cmyk() {
    let sh = "/Shading << /S << /ShadingType 2 /Coords [0 0 10 0] /ColorSpace [/Separation /Gold /DeviceCMYK 5 0 R] /Function << /FunctionType 2 /Domain [0 1] /C0 [0] /C1 [1] /N 1 >> >> >>";
    let mut doc = page(sh, "/S sh", &[]);
    let done = convert_spots_to_process(&mut doc, &[]).unwrap();
    assert_eq!(done.shadings, 1, "{done:?}");
    let page = doc.get(r(3));
    let shading = page
        .as_dict()
        .and_then(|d| d.get(b"Resources"))
        .and_then(Object::as_dict)
        .and_then(|d| d.get(b"Shading"))
        .and_then(Object::as_dict)
        .and_then(|d| d.get(b"S"))
        .and_then(Object::as_dict)
        .unwrap()
        .clone();
    assert_eq!(shading.name(b"ColorSpace"), Some(&b"DeviceCMYK"[..]));
    let pieces = shading.get(b"Function").and_then(Object::as_dict).and_then(|f| f.get(b"Functions")).and_then(Object::as_array).unwrap().clone();
    let end = |piece: &Object, key: &[u8]| -> Vec<f64> {
        piece.as_dict().unwrap().get(key).unwrap().as_array().unwrap().iter().filter_map(Object::as_f64).collect()
    };
    assert!(
        close(&end(&pieces[0], b"C0"), &gold(0.0)) && close(&end(pieces.last().unwrap(), b"C1"), &gold(1.0)),
        "the ends are the spot's ends in CMYK"
    );
}

#[test]
fn an_ink_named_with_hex_escapes_is_the_one_with_those_bytes() {
    let res = "/ColorSpace << /G [/Separation /PANTONE#20871#20C /DeviceCMYK 5 0 R] >>";
    let mut doc = page(res, "/G cs 1 scn 0 0 10 10 re f", &[]);
    let missed = convert_spots_to_process(&mut doc, &["PANTONE#20872#20C".into()]).unwrap();
    assert!(missed.converted() == 0 && missed.notes.iter().any(|n| n.contains("872")), "an ink no space names is reported: {missed:?}");
    let done = convert_spots_to_process(&mut doc, &["PANTONE#20871#20C".into()]).unwrap();
    assert!(done.paints > 0, "{done:?}");
    assert!(convert_spots_to_process(&mut doc, &["Black".into()]).is_err(), "a process ink is not a spot");
}

#[test]
fn an_image_whose_soft_mask_has_a_matte_is_refused() {
    let more = [
        "<< /Type /XObject /Subtype /Image /Width 2 /Height 1 /BitsPerComponent 8 /SMask 7 0 R /ColorSpace [/Separation /Gold /DeviceCMYK 5 0 R] >>hex:00FF",
        "<< /Type /XObject /Subtype /Image /Width 2 /Height 1 /BitsPerComponent 8 /ColorSpace /DeviceGray /Matte [0] >>hex:FF80",
    ];
    let mut doc = page("/XObject << /I 6 0 R >>", "/I Do", &more);
    let done = convert_spots_to_process(&mut doc, &["Gold".into()]).unwrap();
    assert_eq!(done.images, 0, "{done:?}");
    assert!(done.refused.iter().any(|f| f.reason.contains("matte")), "{done:?}");
    assert_eq!(stream(&doc, r(6)).dict.get(b"ColorSpace").and_then(Object::as_array).map(Vec::len), Some(4), "the image is left as it was");
}

#[test]
fn an_ink_named_only_by_a_converted_image_is_not_reported_missing() {
    let more =
        ["<< /Type /XObject /Subtype /Image /Width 2 /Height 1 /BitsPerComponent 8 /ColorSpace [/Separation /Gold /DeviceCMYK 5 0 R] >>hex:00FF"];
    let mut doc = page("/XObject << /I 6 0 R >>", "/I Do", &more);
    let done = convert_spots_to_process(&mut doc, &["Gold".into()]).unwrap();
    assert_eq!(done.images, 1, "{done:?}");
    assert!(!done.notes.iter().any(|n| n.contains("Gold")), "Gold is named by the image's space: {done:?}");
}

/// One page drawing content streams 4 and 6 (object 5 is the Gold tint transform), then `more`.
fn two_streams(resources: &str, first: &str, second: &str, more: &[&str]) -> Document {
    let page = format!("<< /Type /Page /Parent 2 0 R /Resources << {resources} >> /Contents [4 0 R 6 0 R] >>");
    let (a, b) = (format!("<< >>stream:{first}"), format!("<< >>stream:{second}"));
    let mut objs = vec![CATALOG, PAGES, &page, &a, GOLD_TINT, &b];
    objs.extend_from_slice(more);
    pdf(&objs)
}

#[test]
fn a_colour_whose_operands_end_one_content_stream_keeps_them() {
    let mut doc = two_streams(GOLD_SPACE, "/G cs 0.5", "scn 0 0 10 10 re f", &[]);
    convert_spots_to_process(&mut doc, &["Gold".into()]).unwrap();
    let fills: Vec<Vec<f64>> = [r(4), r(6)].iter().flat_map(|s| operands(&doc, *s, "k")).collect();
    assert!(close(fills.last().unwrap(), &gold(0.5)), "the tint in the first stream is the colour's: {fills:?}");
    assert!(operands(&doc, r(6), "scn").is_empty(), "the split operator is replaced whole");
}

#[test]
fn a_page_with_unreadable_content_converts_none_of_its_forms() {
    let more = ["<< /Type /XObject /Subtype /Form /BBox [0 0 10 10] >>stream:0.25 scn 0 0 10 10 re f"];
    let page = format!("<< /Type /Page /Parent 2 0 R /Resources << {GOLD_SPACE} /XObject << /F 7 0 R >> >> /Contents [4 0 R 6 0 R] >>");
    // Object 6 is not a stream.
    let mut doc = pdf(&[CATALOG, PAGES, &page, "<< >>stream:/G cs /F Do", GOLD_TINT, "<< /Kind /NotAStream >>", more[0]]);
    let done = convert_spots_to_process(&mut doc, &["Gold".into()]).unwrap();
    assert!(operands(&doc, r(7), "k").is_empty() && operands(&doc, r(4), "k").is_empty(), "nothing on the page changes: {done:?}");
    assert!(done.refused.iter().any(|f| f.reason.contains("none of its page")), "{done:?}");
}

#[test]
fn a_page_whose_only_content_cannot_be_read_is_reported_as_incomplete() {
    let page = |contents: &str| format!("<< /Type /Page /Parent 2 0 R /Resources << {GOLD_SPACE} >> /Contents {contents} >>");
    // Object 6 is a second page whose only stream names a filter it can't be decoded with.
    let pages = "<< /Type /Pages /Kids [3 0 R 6 0 R] /Count 2 /MediaBox [0 0 200 200] >>";
    let (first, second) = (page("4 0 R"), page("7 0 R"));
    let broken = "<< /Filter /NoSuchFilter >>stream:garbage";
    let mut doc = pdf(&[CATALOG, pages, &first, "<< >>stream:/G cs 0.5 scn 0 0 10 10 re f", GOLD_TINT, &second, broken]);
    let done = convert_spots_to_process(&mut doc, &["Gold".into()]).unwrap();
    assert!(done.converted() > 0 && done.refused.is_empty(), "the readable page converts: {done:?}");
    assert!(!done.incomplete.is_empty(), "and the page that could not be read is not forgotten: {done:?}");
    let mut whole =
        pdf(&[CATALOG, pages, &first, "<< >>stream:/G cs 0.5 scn 0 0 10 10 re f", GOLD_TINT, &second, "<< >>stream:/G cs 0.5 scn 0 0 10 10 re f"]);
    let done = convert_spots_to_process(&mut whole, &["Gold".into()]).unwrap();
    assert!(done.incomplete.is_empty(), "a document that reads through reports nothing: {done:?}");
}

const SILVER: &str = "<< /FunctionType 2 /Domain [0 1] /C0 [0 0 0 0] /C1 [0 0 0 0.3] /N 1 >>";

#[test]
fn a_form_drawn_under_two_colour_states_is_left_whole() {
    let more = [SILVER, "<< /Type /XObject /Subtype /Form /BBox [0 0 10 10] >>stream:0.25 scn 0 0 10 10 re f"];
    let res = "/ColorSpace << /G [/Separation /Gold /DeviceCMYK 5 0 R] /S [/Separation /Silver /DeviceCMYK 6 0 R] >> /XObject << /F 7 0 R >>";
    let mut doc = page(res, "/G cs /F Do /S cs /F Do", &more);
    let done = convert_spots_to_process(&mut doc, &["Gold".into()]).unwrap();
    assert!(operands(&doc, r(7), "k").is_empty(), "Silver's call must not draw Gold's CMYK: {done:?}");
    assert!(operands(&doc, r(4), "k").is_empty(), "and the page keeps its spot");
    assert!(!done.refused.is_empty(), "{done:?}");
}

#[test]
fn a_form_two_pages_draw_under_different_inks_is_left_on_both() {
    let pages = "<< /Type /Pages /Kids [3 0 R 8 0 R] /Count 2 /MediaBox [0 0 200 200] >>";
    let res =
        |cs: &str| format!("<< /Type /Page /Parent 2 0 R /Resources << /ColorSpace << /C {cs} >> /XObject << /F 7 0 R >> >> /Contents 4 0 R >>");
    let gold_page = res("[/Separation /Gold /DeviceCMYK 5 0 R]");
    let silver_page = res("[/Separation /Silver /DeviceCMYK 6 0 R]");
    let mut doc = pdf(&[
        CATALOG,
        pages,
        &gold_page,
        "<< >>stream:/C cs /F Do",
        GOLD_TINT,
        SILVER,
        "<< /Type /XObject /Subtype /Form /BBox [0 0 10 10] >>stream:0.25 scn 0 0 10 10 re f",
        &silver_page,
    ]);
    let done = convert_spots_to_process(&mut doc, &["Gold".into()]).unwrap();
    assert!(operands(&doc, r(7), "k").is_empty(), "the Silver page draws the form too: {done:?}");
    assert!(done.refused.iter().any(|f| f.reason.contains("different colour states")), "{done:?}");
}

/// Forms 10 to 49, each drawing the next as `/N`, past the nesting limit; the last one's
/// XObjects are `last`.
fn deep_chain(last: &str) -> Vec<String> {
    chain_from(10, 40, last)
}

/// `len` forms from object `first`, each drawing the next as `/N`; the last one's XObjects are
/// `last`.
fn chain_from(first: u32, len: u32, last: &str) -> Vec<String> {
    (0..len)
        .map(|i| {
            let xobjects = if i + 1 == len { last.to_string() } else { format!("/N {} 0 R", first + 1 + i) };
            format!("<< /Type /XObject /Subtype /Form /BBox [0 0 10 10] /Resources << /XObject << {xobjects} >> >> >>stream:/N Do")
        })
        .collect()
}

#[test]
fn a_form_another_page_reaches_too_deep_to_follow_is_left() {
    // The Silver page reaches the form only past the nesting limit, so it never sees the form's
    // colours; the Gold page's rewrite of it would change what the Silver page draws.
    let pages = "<< /Type /Pages /Kids [3 0 R 8 0 R] /Count 2 /MediaBox [0 0 200 200] >>";
    let gold_page = "<< /Type /Page /Parent 2 0 R /Resources << /ColorSpace << /C [/Separation /Gold /DeviceCMYK 5 0 R] >> /XObject << /F 7 0 R >> >> /Contents 4 0 R >>";
    let silver_page = "<< /Type /Page /Parent 2 0 R /Resources << /ColorSpace << /C [/Separation /Silver /DeviceCMYK 6 0 R] >> /XObject << /N 10 0 R >> >> /Contents 9 0 R >>";
    let chain = deep_chain("/N 7 0 R");
    let mut objs = vec![
        CATALOG,
        pages,
        gold_page,
        "<< >>stream:/C cs /F Do",
        GOLD_TINT,
        SILVER,
        "<< /Type /XObject /Subtype /Form /BBox [0 0 10 10] >>stream:0.25 scn 0 0 10 10 re f",
        silver_page,
        "<< >>stream:/C cs /N Do",
    ];
    objs.extend(chain.iter().map(String::as_str));
    let mut doc = pdf(&objs);
    let done = convert_spots_to_process(&mut doc, &["Gold".into()]).unwrap();
    assert!(operands(&doc, r(7), "k").is_empty(), "the Silver page draws the form too: {done:?}");
    assert!(done.refused.iter().any(|f| f.reason.contains("could not be followed")), "{done:?}");
}

#[test]
fn a_page_drawing_more_forms_than_can_be_listed_leaves_every_page() {
    // Past the nesting limit the Silver page names more forms than can be listed, so it may
    // draw any form, the Gold page's among them.
    let pages = "<< /Type /Pages /Kids [3 0 R 8 0 R] /Count 2 /MediaBox [0 0 200 200] >>";
    let gold_page = "<< /Type /Page /Parent 2 0 R /Resources << /ColorSpace << /C [/Separation /Gold /DeviceCMYK 5 0 R] >> /XObject << /F 7 0 R >> >> /Contents 4 0 R >>";
    let silver_page = "<< /Type /Page /Parent 2 0 R /Resources << /XObject << /N 10 0 R >> >> /Contents 9 0 R >>";
    // Distinct forms, though none of them exists: listing them is what is too much.
    let many: String = (0..5000).map(|i| format!("/M{i} {} 0 R ", 100 + i)).collect();
    let chain = deep_chain(&many);
    let mut objs = vec![
        CATALOG,
        pages,
        gold_page,
        "<< >>stream:/C cs /F Do",
        GOLD_TINT,
        SILVER,
        "<< /Type /XObject /Subtype /Form /BBox [0 0 10 10] >>stream:0.25 scn 0 0 10 10 re f",
        silver_page,
        "<< >>stream:/N Do",
    ];
    objs.extend(chain.iter().map(String::as_str));
    let mut doc = pdf(&objs);
    let done = convert_spots_to_process(&mut doc, &["Gold".into()]).unwrap();
    assert!(operands(&doc, r(7), "k").is_empty(), "{done:?}");
    assert!(done.refused.iter().any(|f| f.reason.contains("can be followed")), "{done:?}");
}

#[test]
fn a_form_shared_with_a_page_that_is_refused_is_left_on_both() {
    // Both pages draw the form under Gold, so its rewrite agrees; the second page also has a
    // content stream that can't be read, which refuses it, and so the first page too.
    let pages = "<< /Type /Pages /Kids [3 0 R 8 0 R] /Count 2 /MediaBox [0 0 200 200] >>";
    let res = format!("/Resources << {GOLD_SPACE} /XObject << /F 7 0 R >> >>");
    let first = format!("<< /Type /Page /Parent 2 0 R {res} /Contents 4 0 R >>");
    let second = format!("<< /Type /Page /Parent 2 0 R {res} /Contents [9 0 R 6 0 R] >>");
    let mut doc = pdf(&[
        CATALOG,
        pages,
        &first,
        "<< >>stream:/G cs 0.5 scn 0 0 5 5 re f /F Do",
        GOLD_TINT,
        "<< /Kind /NotAStream >>",
        "<< /Type /XObject /Subtype /Form /BBox [0 0 10 10] >>stream:0.25 scn 0 0 10 10 re f",
        &second,
        "<< >>stream:/G cs /F Do",
    ]);
    let done = convert_spots_to_process(&mut doc, &[]).unwrap();
    assert!(operands(&doc, r(7), "k").is_empty() && operands(&doc, r(4), "k").is_empty(), "{done:?}");
    assert!(done.refused.iter().any(|f| f.reason.contains("could not be converted")), "{done:?}");
}

#[test]
fn type_3_text_shown_in_a_converted_colour_leaves_the_page() {
    let res = format!("{GOLD_SPACE} /Font << /T << /Type /Font /Subtype /Type3 >> >>");
    let mut doc = page(&res, "/G cs 0.5 scn BT /T 12 Tf (a) Tj ET", &[]);
    let done = convert_spots_to_process(&mut doc, &["Gold".into()]).unwrap();
    assert!(operands(&doc, r(4), "k").is_empty(), "its glyphs may set colours in Gold: {done:?}");
    assert!(done.refused.iter().any(|f| f.reason.contains("Type 3")), "{done:?}");
    let res = format!("{GOLD_SPACE} /ExtGState << /T << /Font [<< /Type /Font /Subtype /Type3 >> 12] >> >>");
    let mut doc = page(&res, "/G cs 0.5 scn /T gs BT (a) Tj ET", &[]);
    let done = convert_spots_to_process(&mut doc, &["Gold".into()]).unwrap();
    assert!(operands(&doc, r(4), "k").is_empty(), "a graphics state can select the font too: {done:?}");
}

#[test]
fn text_overprint_follows_the_rendering_mode() {
    // Text needs a font set before it is shown (§9.3.1).
    let res = format!("{GOLD_SPACE} /ExtGState << /O << /OP true >> >> /Font << /F << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> >>");
    let mut stroked = page(&res, "/O gs /G CS 1 SCN BT /F 12 Tf 1 Tr (a) Tj ET", &[]);
    let done = convert_spots_to_process(&mut stroked, &[]).unwrap();
    assert_eq!(done.overprint_changed, vec![r(4)], "stroked text overprints in the converted stroke: {done:?}");
    let mut hidden = page(&res, "/O gs /G cs 1 scn BT /F 12 Tf 3 Tr (a) Tj ET", &[]);
    let done = convert_spots_to_process(&mut hidden, &[]).unwrap();
    assert!(done.overprint_changed.is_empty() && done.paints > 0, "invisible text paints nothing: {done:?}");
    let mut restored = page(&res, "/O gs /G cs 1 scn q 3 Tr Q BT /F 12 Tf (a) Tj ET", &[]);
    let done = convert_spots_to_process(&mut restored, &[]).unwrap();
    assert_eq!(done.overprint_changed, vec![r(4)], "Q restores filled text: {done:?}");
}

#[test]
fn a_page_whose_saves_are_too_deep_to_follow_is_left() {
    // After the saves and restores the fill space is DeviceGray again, not Gold; a tracker that
    // dropped saves past its limit but still restored would hand the second stream Gold.
    let first = format!("/G cs q /DeviceGray cs {}{}", "q ".repeat(600), "Q ".repeat(600));
    let mut doc = two_streams(GOLD_SPACE, &first, "0.5 scn 0 0 10 10 re f", &[]);
    let done = convert_spots_to_process(&mut doc, &[]).unwrap();
    assert!(operands(&doc, r(6), "k").is_empty() && operands(&doc, r(4), "k").is_empty(), "{done:?}");
    assert!(done.refused.iter().any(|f| f.reason.contains("deep")), "{done:?}");
}

#[test]
fn an_overprinted_stencil_mask_in_a_converted_fill_is_reported() {
    let res = format!("{GOLD_SPACE} /ExtGState << /O << /OP true >> >> /XObject << /M 6 0 R >>");
    let mask = "<< /Type /XObject /Subtype /Image /Width 8 /Height 1 /BitsPerComponent 1 /ImageMask true >>hex:AA";
    let mut doc = page(&res, "/O gs /G cs 0.5 scn /M Do", &[mask]);
    let done = convert_spots_to_process(&mut doc, &[]).unwrap();
    assert!(done.paints > 0 && done.overprint_changed.contains(&r(4)), "the stencil paints the fill colour, now CMYK: {done:?}");
}

#[test]
fn an_object_whose_header_has_another_generation_than_the_xref_is_still_converted() {
    let image =
        "<< /Type /XObject /Subtype /Image /Width 2 /Height 1 /BitsPerComponent 8 /ColorSpace [/Separation /Gold /DeviceCMYK 5 0 R] >>hex:00FF";
    let page = "<< /Type /Page /Parent 2 0 R /Resources << /XObject << /I 6 1 R >> >> /Contents 4 0 R >>";
    let mut doc = pdf_with_generations(&[CATALOG, PAGES, page, "<< >>stream:/I Do", GOLD_TINT, image], &[6]);
    let done = convert_spots_to_process(&mut doc, &[]).unwrap();
    assert_eq!(done.images, 1, "{done:?}");
    let converted = stream(&doc, ObjRef::new(6, 1));
    assert_eq!(converted.dict.name(b"ColorSpace"), Some(&b"DeviceCMYK"[..]), "the page's reference still reaches the converted image");
}

#[test]
fn overprint_is_reported_for_an_image_in_an_indexed_space_over_the_spot() {
    let res = "/ExtGState << /O << /OP true >> >> /XObject << /I 6 0 R >>";
    let direct = "<< /Type /XObject /Subtype /Image /Width 2 /Height 1 /BitsPerComponent 8 /ColorSpace [/Indexed [/Separation /Gold /DeviceCMYK 5 0 R] 1 <80FF>] >>hex:0001";
    let mut doc = page(res, "/O gs /I Do", &[direct]);
    let done = convert_spots_to_process(&mut doc, &[]).unwrap();
    assert!(done.lookups == 1 && done.overprint_changed.contains(&r(4)), "a direct Indexed space: {done:?}");
    let by_reference = "<< /Type /XObject /Subtype /Image /Width 2 /Height 1 /BitsPerComponent 8 /ColorSpace 7 0 R >>hex:0001";
    let indexed = "[/Indexed [/Separation /Gold /DeviceCMYK 5 0 R] 1 <80FF>]";
    let mut doc = page(res, "/O gs /I Do", &[by_reference, indexed]);
    let done = convert_spots_to_process(&mut doc, &[]).unwrap();
    assert!(done.lookups == 1 && done.overprint_changed.contains(&r(4)), "an Indexed space held by reference: {done:?}");
    let mut plain = page(res, "/I Do", &[direct]);
    let done = convert_spots_to_process(&mut plain, &[]).unwrap();
    assert!(done.lookups == 1 && done.overprint_changed.is_empty(), "no overprint, nothing to report: {done:?}");
}

#[test]
fn overprint_is_reported_only_for_an_image_or_shading_that_converts() {
    let res = "/ExtGState << /O << /OP true >> >> /XObject << /I 6 0 R >>";
    let image = |mask: &str| {
        format!(
            "<< /Type /XObject /Subtype /Image /Width 2 /Height 1 /BitsPerComponent 8 {mask} /ColorSpace [/Separation /Gold /DeviceCMYK 5 0 R] >>hex:00FF"
        )
    };
    let (keyed, plain) = (image("/Mask [0 0]"), image(""));
    let mut refused = page(res, "/O gs /I Do", &[&keyed]);
    let done = convert_spots_to_process(&mut refused, &[]).unwrap();
    assert!(done.images == 0 && done.overprint_changed.is_empty(), "a refused image keeps its overprint: {done:?}");
    let mut converted = page(res, "/O gs /I Do", &[&plain]);
    let done = convert_spots_to_process(&mut converted, &[]).unwrap();
    assert!(done.images == 1 && done.overprint_changed.contains(&r(4)), "a converted one does not: {done:?}");
    let sh = |domain: &str| {
        format!(
            "/ExtGState << /O << /OP true >> >> /Shading << /S << /ShadingType 2 /Coords [0 0 10 0] /Domain {domain} /ColorSpace [/Separation /Gold /DeviceCMYK 5 0 R] /Function << /FunctionType 2 /Domain [0 1] /C0 [0] /C1 [1] /N 1 >> >> >>"
        )
    };
    let mut refused = page(&sh("[1 1]"), "/O gs /S sh", &[]);
    let done = convert_spots_to_process(&mut refused, &[]).unwrap();
    assert!(done.shadings == 0 && done.overprint_changed.is_empty(), "a refused shading keeps its overprint: {done:?}");
    let mut converted = page(&sh("[0 1]"), "/O gs /S sh", &[]);
    let done = convert_spots_to_process(&mut converted, &[]).unwrap();
    assert!(done.shadings == 1 && done.overprint_changed.contains(&r(4)), "a converted one does not: {done:?}");
}

#[test]
fn a_painted_shading_pattern_in_the_spot_loses_its_overprint() {
    let res = "/ExtGState << /O << /OP true >> >> /Pattern << /P << /PatternType 2 /Shading << /ShadingType 2 /Coords [0 0 10 0] /ColorSpace [/Separation /Gold /DeviceCMYK 5 0 R] /Function << /FunctionType 2 /Domain [0 1] /C0 [0] /C1 [1] /N 1 >> >> >> >>";
    let mut filled = page(res, "/O gs /Pattern cs /P scn 0 0 10 10 re f", &[]);
    let done = convert_spots_to_process(&mut filled, &[]).unwrap();
    assert!(done.shadings == 1 && done.overprint_changed.contains(&r(4)), "a filled shading pattern now overprints in CMYK: {done:?}");
    let mut unpainted = page(res, "/O gs /Pattern cs /P scn 0 0 10 10 re n", &[]);
    let done = convert_spots_to_process(&mut unpainted, &[]).unwrap();
    assert!(done.shadings == 1 && done.overprint_changed.is_empty(), "a selection never painted loses nothing: {done:?}");
}

/// A page whose `/P` is a shading pattern in the Gold spot, with `/O` setting `/OP true` and `/S`
/// setting `/OP true /op false`: stroke overprinted, fill not.
fn shading_pattern_page(content: &str, more: &[&str]) -> Document {
    let res = "/ExtGState << /O << /OP true >> /S << /OP true /op false >> >> /XObject << /M 6 0 R >> /Pattern << /P << /PatternType 2 /Shading << /ShadingType 2 /Coords [0 0 10 0] /ColorSpace [/Separation /Gold /DeviceCMYK 5 0 R] /Function << /FunctionType 2 /Domain [0 1] /C0 [0] /C1 [1] /N 1 >> >> >> >>";
    page(res, content, more)
}

/// Whether converting `content` on a [`shading_pattern_page`] reports the page's stream.
fn pattern_overprint_reported(content: &str, more: &[&str]) -> bool {
    let mut doc = shading_pattern_page(content, more);
    let done = convert_spots_to_process(&mut doc, &[]).unwrap();
    assert_eq!(done.shadings, 1, "the pattern's shading converts either way: {done:?}");
    done.overprint_changed.contains(&r(4))
}

#[test]
fn a_shading_pattern_follows_the_fill_and_stroke_overprint_apart() {
    let (stroke, fill) = ("0 0 m 9 9 l S", "0 0 10 10 re f");
    assert!(pattern_overprint_reported(&format!("/S gs /Pattern CS /P SCN {stroke}"), &[]), "the stroke overprints, so its pattern is reported");
    assert!(!pattern_overprint_reported(&format!("/S gs /Pattern cs /P scn {fill}"), &[]), "the fill does not, so its pattern is not");
    assert!(!pattern_overprint_reported(&format!("/S gs /Pattern CS /P SCN {fill}"), &[]), "a stroke pattern is not the fill's");
    assert!(!pattern_overprint_reported(&format!("/S gs /Pattern cs /P scn {stroke}"), &[]), "nor a fill pattern the stroke's");
}

#[test]
fn a_colour_set_after_a_shading_pattern_clears_it() {
    let fill = "0 0 10 10 re f";
    assert!(pattern_overprint_reported(&format!("/O gs /Pattern cs /P scn {fill}"), &[]), "the pattern painted is reported");
    assert!(!pattern_overprint_reported(&format!("/O gs /Pattern cs /P scn 0.5 g {fill}"), &[]), "g replaces the fill");
    assert!(!pattern_overprint_reported(&format!("/O gs /Pattern cs /P scn /DeviceGray cs {fill}"), &[]), "and so does cs");
    assert!(pattern_overprint_reported(&format!("/O gs /Pattern cs /P scn 0 G {fill}"), &[]), "a stroke colour leaves the fill's pattern");
}

#[test]
fn invisible_text_does_not_paint_its_shading_pattern() {
    let text = |mode: u8| format!("/O gs /Pattern cs /P scn BT {mode} Tr (a) Tj ET");
    assert!(pattern_overprint_reported(&text(0), &[]), "filled text paints the pattern");
    assert!(!pattern_overprint_reported(&text(7), &[]), "Tr 7 paints nothing");
}

#[test]
fn a_stencil_mask_paints_the_fill_shading_pattern() {
    let mask = "<< /Type /XObject /Subtype /Image /Width 8 /Height 1 /BitsPerComponent 1 /ImageMask true >>hex:AA";
    let inline = "BI /IM true /W 8 /H 1 /BPC 1 ID U EI";
    assert!(pattern_overprint_reported("/O gs /Pattern cs /P scn /M Do", &[mask]), "a stencil XObject paints the fill pattern");
    assert!(pattern_overprint_reported(&format!("/O gs /Pattern cs /P scn {inline}"), &[mask]), "and so does an inline stencil");
    assert!(!pattern_overprint_reported(&format!("/S gs /Pattern cs /P scn /M Do {inline}"), &[mask]), "not with the fill's overprint off");
}

/// Indirect shading patterns and shadings, each painted in its own form under `/OP true`:
/// forms 6 and 7 fill with patterns `/A` and `/B` (13, 14), both on Gold shading 17, `/A`
/// selected twice; form 8 fills with `/C` (15), on Gold shading 18, refused for its empty
/// domain; form 9 fills with `/D` (16), on shading 19 in Silver, refused for its RGB alternate;
/// forms 10 and 11 `sh` shadings 17 and 18; form 12 fills with the pattern its caller set.
fn indirect_patterns_page() -> Document {
    let res = "/ExtGState << /O << /OP true >> >> /Pattern << /A 13 0 R /B 14 0 R /C 15 0 R /D 16 0 R >> /Shading << /T 17 0 R /U 18 0 R >> /XObject << /FA 6 0 R /FB 7 0 R /FC 8 0 R /FD 9 0 R /FS 10 0 R /FU 11 0 R /FX 12 0 R >>";
    let form = |body: &str| format!("<< /Type /XObject /Subtype /Form /BBox [0 0 10 10] >>stream:{body}");
    let fill = |p: &str| form(&format!("/Pattern cs /{p} scn 0 0 10 10 re f"));
    let gold = |domain: &str| {
        format!(
            "<< /ShadingType 2 /Coords [0 0 10 0] /Domain {domain} /ColorSpace [/Separation /Gold /DeviceCMYK 5 0 R] /Function << /FunctionType 2 /Domain [0 1] /C0 [0] /C1 [1] /N 1 >> >>"
        )
    };
    let pattern = |s: u32| format!("<< /PatternType 2 /Shading {s} 0 R >>");
    let more = [
        form("/Pattern cs /A scn 0 0 10 10 re f /A scn 0 0 5 5 re f"),
        fill("B"),
        fill("C"),
        fill("D"),
        form("/T sh"),
        form("/U sh"),
        form("0 0 10 10 re f"),
        pattern(17),
        pattern(17),
        pattern(18),
        pattern(19),
        gold("[0 1]"),
        gold("[1 1]"),
        "<< /ShadingType 2 /Coords [0 0 10 0] /ColorSpace [/Separation /Silver /DeviceRGB 20 0 R] /Function << /FunctionType 2 /Domain [0 1] /C0 [0] /C1 [1] /N 1 >> >>".into(),
        "<< /FunctionType 2 /Domain [0 1] /C0 [1 1 1] /C1 [0.7 0.7 0.7] /N 1 >>".into(),
    ];
    let more: Vec<&str> = more.iter().map(String::as_str).collect();
    page(res, "/O gs /FA Do /FB Do /FC Do /FD Do /FS Do /FU Do /Pattern cs /A scn /FX Do", &more)
}

#[test]
fn indirect_patterns_on_one_shading_share_it_and_others_stay_apart() {
    let mut doc = indirect_patterns_page();
    let done = convert_spots_to_process(&mut doc, &[]).unwrap();
    assert_eq!(done.shadings, 1, "only the shading both patterns name converts: {done:?}");
    assert!(done.refused.iter().any(|f| f.ink == "Silver" && f.reason.contains("DeviceCMYK")), "Silver is refused: {done:?}");
    let mut reported = done.overprint_changed.clone();
    reported.sort();
    assert_eq!(
        reported,
        [r(6), r(7), r(10), r(12)],
        "the streams painting the converted shading lose overprint, by either pattern, by `sh`, or in a form \
         filling with its caller's pattern; those painting a refused shading or a refused space keep it"
    );
}

#[test]
fn a_space_nothing_was_converted_out_of_is_not_counted() {
    let keyed = "<< /Type /XObject /Subtype /Image /Width 2 /Height 1 /BitsPerComponent 8 /Mask [0 0] /ColorSpace [/Separation /Gold /DeviceCMYK 5 0 R] >>hex:00FF";
    let mut doc = page("/XObject << /I 6 0 R >>", "/I Do", &[keyed]);
    let done = convert_spots_to_process(&mut doc, &[]).unwrap();
    assert!(done.images == 0 && !done.refused.is_empty(), "{done:?}");
    assert_eq!(done.spaces, 0, "the image was refused, so nothing came out of its space: {done:?}");
}

#[test]
fn an_overprinted_inline_stencil_in_a_converted_fill_is_reported() {
    let stencil = "BI /IM true /W 8 /H 1 /BPC 1 ID U EI";
    let res = format!("{GOLD_SPACE} /ExtGState << /O << /OP true >> >>");
    let mut doc = page(&res, &format!("/O gs /G cs 0.5 scn {stencil}"), &[]);
    let done = convert_spots_to_process(&mut doc, &[]).unwrap();
    assert!(done.paints > 0 && done.overprint_changed.contains(&r(4)), "the stencil paints the fill colour, now CMYK: {done:?}");
    let mut off = page(GOLD_SPACE, &format!("/G cs 0.5 scn {stencil}"), &[]);
    let done = convert_spots_to_process(&mut off, &[]).unwrap();
    assert!(done.paints > 0 && done.overprint_changed.is_empty(), "with overprint off nothing loses it: {done:?}");
    let mut gray = page(&res, &format!("/O gs /G CS 1 SCN /DeviceGray cs 0.5 sc {stencil}"), &[]);
    let done = convert_spots_to_process(&mut gray, &[]).unwrap();
    assert!(done.paints > 0 && done.overprint_changed.is_empty(), "a stencil in a fill not converted keeps its overprint: {done:?}");
}

#[test]
fn a_space_only_a_refused_page_uses_is_not_counted() {
    let page = format!("<< /Type /Page /Parent 2 0 R /Resources << {GOLD_SPACE} >> /Contents [4 0 R 6 0 R] >>");
    // Object 6 is not a stream, so the page is refused although its first stream converts.
    let mut doc = pdf(&[CATALOG, PAGES, &page, "<< >>stream:/G cs 0.5 scn 0 0 5 5 re f", GOLD_TINT, "<< /Kind /NotAStream >>"]);
    let done = convert_spots_to_process(&mut doc, &[]).unwrap();
    assert!(operands(&doc, r(4), "k").is_empty() && done.refused.iter().any(|f| f.reason.contains("none of its page")), "{done:?}");
    assert_eq!(done.spaces, 0, "nothing came out of Gold on the refused page: {done:?}");
}

/// Page 3 converts form 7 under Gold; page 8, whose content is object 9 and whose resources are
/// `resources`, draws in DeviceGray, where the form's `scn` is a grey. Then `more`, from object 10.
fn gold_and_grey_pages(resources: &str, content: &str, more: &[&str]) -> Document {
    let pages = "<< /Type /Pages /Kids [3 0 R 8 0 R] /Count 2 /MediaBox [0 0 200 200] >>";
    let gold_page = format!("<< /Type /Page /Parent 2 0 R /Resources << {GOLD_SPACE} /XObject << /F 7 0 R >> >> /Contents 4 0 R >>");
    let grey_page = format!("<< /Type /Page /Parent 2 0 R /Resources << {resources} >> /Contents 9 0 R >>");
    let content = format!("<< >>stream:{content}");
    let mut objs = vec![CATALOG, pages, &gold_page, "<< >>stream:/G cs /F Do", GOLD_TINT, SILVER, FORM, &grey_page, &content];
    objs.extend_from_slice(more);
    pdf(&objs)
}

#[test]
fn a_form_reached_through_a_wrapper_under_other_resources_is_left() {
    // Form 72 has no resources of its own, so its `/T` is its caller's: form 73 at the end of the
    // first chain, the Gold page's form at the end of the second. Each chain draws it just past
    // the nesting limit.
    let mut more = chain_from(10, 31, "/N 72 0 R /T 73 0 R");
    more.extend(chain_from(41, 31, "/N 72 0 R /T 7 0 R"));
    more.push("<< /Type /XObject /Subtype /Form /BBox [0 0 10 10] >>stream:/T Do".into());
    more.push("<< /Type /XObject /Subtype /Form /BBox [0 0 10 10] >>stream:0 0 1 1 re f".into());
    let more: Vec<&str> = more.iter().map(String::as_str).collect();
    let mut doc = gold_and_grey_pages("/XObject << /N 10 0 R /M 41 0 R >>", "/N Do /M Do", &more);
    let done = convert_spots_to_process(&mut doc, &["Gold".into()]).unwrap();
    assert!(operands(&doc, r(7), "k").is_empty(), "the grey page draws the form too: {done:?}");
    assert!(done.refused.iter().any(|f| f.reason.contains("could not be followed")), "{done:?}");
}

#[test]
fn a_form_another_page_draws_only_in_a_soft_mask_is_left() {
    let gs = "/ExtGState << /M << /SMask << /S /Luminosity /G 10 0 R >> >> >>";
    let group =
        "<< /Type /XObject /Subtype /Form /BBox [0 0 10 10] /Group << /S /Transparency >> /Resources << /XObject << /F 7 0 R >> >> >>stream:/F Do";
    let mut doc = gold_and_grey_pages(gs, "/M gs 0 0 10 10 re f", &[group]);
    let done = convert_spots_to_process(&mut doc, &["Gold".into()]).unwrap();
    assert!(operands(&doc, r(7), "k").is_empty(), "the mask's group draws the form in grey: {done:?}");
    assert!(operands(&doc, r(4), "k").is_empty() && !done.refused.is_empty(), "and the Gold page is left whole: {done:?}");
}

/// A Type 3 font whose one glyph, object `glyph`, draws form 7 as `/F`.
fn glyph_draws_f(glyph: u32) -> String {
    format!(
        "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1 1] /FontMatrix [1 0 0 1 0 0] /CharProcs << /a {glyph} 0 R >> /Encoding << /Differences [97 /a] >> /FirstChar 97 /LastChar 97 /Widths [1] /Resources << /XObject << /F 7 0 R >> >> >>"
    )
}

const GLYPH: &str = "<< >>stream:1 0 d0 /F Do";
const FORM: &str = "<< /Type /XObject /Subtype /Form /BBox [0 0 10 10] >>stream:0.25 scn 0 0 10 10 re f";

#[test]
fn a_form_drawn_only_by_a_type_3_glyph_is_left() {
    let mut doc = gold_and_grey_pages("/Font << /T 10 0 R >>", "BT /T 12 Tf (a) Tj ET", &[&glyph_draws_f(11), GLYPH]);
    let done = convert_spots_to_process(&mut doc, &["Gold".into()]).unwrap();
    assert!(operands(&doc, r(7), "k").is_empty(), "another page's glyph draws the form in grey: {done:?}");
    // The same, on the page that converts the form.
    let res = format!("{GOLD_SPACE} /XObject << /F 7 0 R >> /Font << /T 8 0 R >>");
    let mut doc = page(&res, "/G cs /F Do /DeviceGray cs BT /T 12 Tf (a) Tj ET", &[SILVER, FORM, &glyph_draws_f(9), GLYPH]);
    let done = convert_spots_to_process(&mut doc, &["Gold".into()]).unwrap();
    assert!(operands(&doc, r(7), "k").is_empty(), "its own glyph draws the form in grey: {done:?}");
    assert!(done.refused.iter().any(|f| f.reason.contains("may also be drawn through content that could not be followed")), "{done:?}");
}

/// A Type 3 font with its own resources, `resources`, whose glyphs are `glyphs`.
fn type3_font(glyphs: &str, resources: &str) -> String {
    format!(
        "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1 1] /FontMatrix [1 0 0 1 0 0] /CharProcs << {glyphs} >> /Encoding << /Differences [97 /a] >> /FirstChar 97 /LastChar 97 /Widths [1] /Resources << {resources} >> >>"
    )
}

#[test]
fn a_page_that_may_draw_more_glyphs_or_mask_streams_than_can_be_listed_is_left() {
    // Distinct glyphs or forms, though none of them exists: listing them is what is too much.
    let many = |name: &str| (0..5000).map(|i| format!("/{name}{i} {} 0 R ", 100 + i)).collect::<String>();
    let font = type3_font(&many("g"), "");
    let res = format!("{GOLD_SPACE} /XObject << /F 6 0 R >> /Font << /T 7 0 R >>");
    let mut doc = page(&res, "/G cs /F Do /DeviceGray cs BT /T 12 Tf (a) Tj ET", &[FORM, &font]);
    let done = convert_spots_to_process(&mut doc, &["Gold".into()]).unwrap();
    assert!(operands(&doc, r(6), "k").is_empty(), "a glyph past the cut may draw the form in grey: {done:?}");
    assert!(done.refused.iter().any(|f| f.reason.contains("than can be listed")), "{done:?}");
    let group = format!(
        "<< /Type /XObject /Subtype /Form /BBox [0 0 10 10] /Group << /S /Transparency >> /Resources << /XObject << {} >> >> >>stream:0 0 1 1 re f",
        many("X")
    );
    let res = format!("{GOLD_SPACE} /XObject << /F 6 0 R >> /ExtGState << /M << /SMask << /S /Luminosity /G 7 0 R >> >> >>");
    let mut doc = page(&res, "/G cs /F Do /DeviceGray cs /M gs 0 0 10 10 re f", &[FORM, &group]);
    let done = convert_spots_to_process(&mut doc, &["Gold".into()]).unwrap();
    assert!(operands(&doc, r(6), "k").is_empty(), "a form past the cut in the mask's group may draw it too: {done:?}");
}

#[test]
fn a_type_3_font_with_its_own_resources_leaves_the_page_converting() {
    // Its glyph's resources do not list the form, however often the font is selected.
    let font = type3_font("/a 8 0 R", "");
    let res = format!("{GOLD_SPACE} /XObject << /F 6 0 R >> /Font << /T 7 0 R >>");
    let content = format!("/G cs /F Do /DeviceGray cs BT {}(a) Tj ET", "/T 12 Tf ".repeat(5000));
    let mut doc = page(&res, &content, &[FORM, &font, "<< >>stream:1 0 d0 0 0 1 1 re f"]);
    let done = convert_spots_to_process(&mut doc, &["Gold".into()]).unwrap();
    let form = operands(&doc, r(6), "k");
    assert!(form.len() == 1 && close(&form[0], &gold(0.25)), "{done:?}");
}

#[test]
fn a_type_3_font_without_resources_also_draws_from_the_page() {
    // The wrapper maps `/F` to form 13, but the glyph of a font without resources may take the
    // page's, where `/F` is the form the Gold page converts (§9.6.5).
    let font = "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1 1] /FontMatrix [1 0 0 1 0 0] /CharProcs << /a 12 0 R >> /Encoding << /Differences [97 /a] >> /FirstChar 97 /LastChar 97 /Widths [1] >>";
    let other = "<< /Type /XObject /Subtype /Form /BBox [0 0 1 1] >>stream:0 0 1 1 re f";
    let own = "/Resources << /XObject << /F 13 0 R >> /Font << /T 11 0 R >> >>";
    let wrapper = format!("<< /Type /XObject /Subtype /Form /BBox [0 0 10 10] {own} >>stream:BT /T 12 Tf (a) Tj ET");
    let mut doc = gold_and_grey_pages("/XObject << /F 7 0 R /W 10 0 R >>", "/W Do", &[&wrapper, font, GLYPH, other]);
    let done = convert_spots_to_process(&mut doc, &["Gold".into()]).unwrap();
    assert!(operands(&doc, r(7), "k").is_empty(), "the glyph may draw the page's form in grey: {done:?}");
    assert!(done.refused.iter().any(|f| f.reason.contains("could not be followed")), "{done:?}");
    // The same font in a soft mask's group, listed without being walked.
    let group = format!("<< /Type /XObject /Subtype /Form /BBox [0 0 10 10] /Group << /S /Transparency >> {own} >>stream:0 0 1 1 re f");
    let gs = "/XObject << /F 7 0 R >> /ExtGState << /M << /SMask << /S /Luminosity /G 10 0 R >> >> >>";
    let mut doc = gold_and_grey_pages(gs, "/M gs 0 0 10 10 re f", &[&group, font, GLYPH, other]);
    let done = convert_spots_to_process(&mut doc, &["Gold".into()]).unwrap();
    assert!(operands(&doc, r(7), "k").is_empty(), "a listed glyph may draw it too: {done:?}");
}

/// A Gold page that selects Type 3 font 6, whose 100 glyphs (objects 9 to 108, each with its own
/// resources) are in CharProcs 7, then sets a soft mask whose group, 8, names `fonts` more fonts
/// sharing those glyphs; whether its fill converted.
fn shared_glyphs_page_converts(fonts: usize) -> bool {
    let font = "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1 1] /FontMatrix [1 0 0 1 0 0] /CharProcs 7 0 R /Encoding << /Differences [97 /g0] >> /FirstChar 97 /LastChar 97 /Widths [1] /Resources << >> >>";
    let procs = format!("<< {} >>", (0..100).map(|i| format!("/g{i} {} 0 R ", 9 + i)).collect::<String>());
    let named: String = (0..fonts).map(|i| format!("/T{i} {font} ")).collect();
    let group = format!(
        "<< /Type /XObject /Subtype /Form /BBox [0 0 1 1] /Group << /S /Transparency >> /Resources << /Font << {named} >> >> >>stream:0 0 1 1 re f"
    );
    let res = format!("{GOLD_SPACE} /Font << /T 6 0 R >> /ExtGState << /M << /SMask << /S /Luminosity /G 8 0 R >> >> >>");
    let mut more = vec![font.to_string(), procs, group];
    more.extend((0..100).map(|_| "<< /Resources << >> >>stream:1 0 d0".to_string()));
    let more: Vec<&str> = more.iter().map(String::as_str).collect();
    let mut doc = page(&res, "/G cs 0.5 scn 0 0 5 5 re f BT /T 12 Tf ET /M gs 0 0 1 1 re f", &more);
    let done = convert_spots_to_process(&mut doc, &["Gold".into()]).unwrap();
    let converted = !operands(&doc, r(4), "k").is_empty();
    assert!(converted || done.refused.iter().any(|f| f.reason.contains("than can be listed")), "{done:?}");
    converted
}

#[test]
fn fonts_sharing_many_glyphs_are_counted_each_time_they_are_met() {
    assert!(shared_glyphs_page_converts(1), "one more font sharing the glyphs is listed");
    assert!(!shared_glyphs_page_converts(100), "a hundred, each meeting every glyph, are more than can be listed");
}

/// Whether converting `content` reports the page's stream, where `/P` is a Gold shading pattern
/// whose own ExtGState is `<< gs >>` and `/O` sets `/OP true`.
fn own_gs_pattern_reported(gs: &str, content: &str) -> bool {
    let res = format!(
        "/ExtGState << /O << /OP true >> >> /Pattern << /P << /PatternType 2 /ExtGState << {gs} >> /Shading << /ShadingType 2 /Coords [0 0 10 0] /ColorSpace [/Separation /Gold /DeviceCMYK 5 0 R] /Function << /FunctionType 2 /Domain [0 1] /C0 [0] /C1 [1] /N 1 >> >> >> >>"
    );
    let mut doc = page(&res, content, &[]);
    let done = convert_spots_to_process(&mut doc, &[]).unwrap();
    assert_eq!(done.shadings, 1, "the pattern's shading converts either way: {done:?}");
    done.overprint_changed.contains(&r(4))
}

#[test]
fn a_shading_pattern_paints_under_its_own_overprint() {
    let (fill, stroke) = ("/Pattern cs /P scn 0 0 10 10 re f", "/Pattern CS /P SCN 0 0 m 9 9 l S");
    assert!(!own_gs_pattern_reported("", fill) && own_gs_pattern_reported("", &format!("/O gs {fill}")), "with none of its own, the caller's");
    assert!(own_gs_pattern_reported("/OP true", fill), "its own turns overprint on for a fill, /op taking /OP");
    assert!(own_gs_pattern_reported("/OP true", stroke), "and for a stroke");
    assert!(!own_gs_pattern_reported("/OP false", &format!("/O gs {fill}")), "its own turns the caller's off");
    assert!(!own_gs_pattern_reported("/OP true /op false", fill), "its /op is the fill's");
    assert!(own_gs_pattern_reported("/op true", fill) && !own_gs_pattern_reported("/op true", stroke), "its /op alone sets the fill's only");
}

/// Whether a Gold page's fill converts when its text selects `selections` times Type 3 font 6,
/// which has no resources and `glyphs` glyphs: `/a` is object 7, the rest name no object.
fn bare_font_page_converts(selections: usize, glyphs: usize) -> bool {
    let procs: String = (1..glyphs).map(|i| format!("/g{i} {} 0 R ", 100 + i)).collect();
    let font = format!(
        "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1 1] /FontMatrix [1 0 0 1 0 0] /CharProcs << /a 7 0 R {procs}>> /Encoding << /Differences [97 /a] >> /FirstChar 97 /LastChar 97 /Widths [1] >>"
    );
    let res = format!("{GOLD_SPACE} /Font << /T 6 0 R >>");
    let content = format!("/G cs 0.5 scn 0 0 5 5 re f /DeviceGray cs BT {}(a) Tj ET", "/T 12 Tf ".repeat(selections));
    let mut doc = page(&res, &content, &[&font, "<< >>stream:1 0 d0 0 0 1 1 re f"]);
    let done = convert_spots_to_process(&mut doc, &["Gold".into()]).unwrap();
    let fill = operands(&doc, r(4), "k");
    // `cs` sets the initial tint, 1, then `scn` sets 0.5.
    let converted = fill.last().is_some_and(|k| close(k, &gold(0.5)));
    assert!(converted || done.refused.iter().any(|f| f.reason.contains("than can be listed")), "{done:?}");
    converted
}

#[test]
fn a_page_selecting_a_type_3_font_without_resources_converts_its_own_content() {
    assert!(bare_font_page_converts(1, 1), "its glyph draws from the page's resources, which draw no stream");
}

#[test]
fn a_font_without_resources_selected_again_is_charged_one_step_each_time() {
    // The glyphs are listed once; each later selection costs one step, not one per glyph.
    assert!(bare_font_page_converts(1500, 2000), "1500 selections of 2000 glyphs fit under the bound");
    assert!(!bare_font_page_converts(2500, 2000), "2500 do not: each repeat is still counted");
}
