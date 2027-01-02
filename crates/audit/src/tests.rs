//! Tests build their own tiny PDFs in code (contributor-original fixtures): no binary files,
//! no Adobe material, exact xref offsets computed by the builder below.

use std::sync::Arc;

use pdfcraft_cos::Document;

use crate::{AuditFinding, FindingKind, audit_redactions};

/// Minimal PDF assembler: objects are numbered 1..=n in order.
struct Builder {
    objects: Vec<Vec<u8>>,
}

impl Builder {
    fn new() -> Self {
        Builder { objects: Vec::new() }
    }

    fn add(&mut self, body: &str) -> usize {
        self.objects.push(body.as_bytes().to_vec());
        self.objects.len()
    }

    fn add_stream(&mut self, data: &[u8]) -> usize {
        self.add_stream_with(data, "")
    }

    fn add_stream_with(&mut self, data: &[u8], dict_extra: &str) -> usize {
        let mut body = format!("<< /Length {} {dict_extra} >>\nstream\n", data.len()).into_bytes();
        body.extend_from_slice(data);
        body.extend_from_slice(b"\nendstream");
        self.objects.push(body);
        self.objects.len()
    }

    fn build(self) -> Vec<u8> {
        let mut out = b"%PDF-1.7\n".to_vec();
        let mut offsets = Vec::new();
        for (i, obj) in self.objects.iter().enumerate() {
            offsets.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
            out.extend_from_slice(obj);
            out.extend_from_slice(b"\nendobj\n");
        }
        let xref_at = out.len();
        let n = self.objects.len() + 1;
        out.extend_from_slice(format!("xref\n0 {n}\n").as_bytes());
        out.extend_from_slice(b"0000000000 65535 f \n");
        for off in offsets {
            out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(b"trailer\n<< ");
        out.extend_from_slice(format!("/Size {n} /Root 1 0 R").as_bytes());
        out.extend_from_slice(b" >>\nstartxref\n");
        out.extend_from_slice(format!("{xref_at}\n").as_bytes());
        out.extend_from_slice(b"%%EOF\n");
        out
    }
}

const FONT: &str = "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>";

/// One page with `content` as its stream; `page_extra` is appended inside the page dict.
fn one_page(content: &[u8], page_extra: &str) -> Vec<u8> {
    let mut b = Builder::new();
    b.add("<< /Type /Catalog /Pages 2 0 R >>");
    b.add("<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    let stream_num = 4;
    b.add(&format!(
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents {stream_num} 0 R /Resources << /Font << /F1 5 0 R >> >> {page_extra} >>"
    ));
    b.add_stream(content);
    b.add(FONT);
    b.build()
}

/// One page with two content streams (`/Contents [4 0 R 5 0 R]`).
fn two_streams(s1: &[u8], s2: &[u8]) -> Vec<u8> {
    two_streams_with_entries(s1, "", s2)
}

fn two_streams_with_entries(s1: &[u8], entries: &str, s2: &[u8]) -> Vec<u8> {
    let mut b = Builder::new();
    b.add("<< /Type /Catalog /Pages 2 0 R >>");
    b.add("<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    b.add(&format!(
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents [{entries} 4 0 R 5 0 R] /Resources << /Font << /F1 6 0 R >> >> >>"
    ));
    b.add_stream(s1);
    b.add_stream(s2);
    b.add(FONT);
    b.build()
}

/// One page whose content stream claims `/FlateDecode` but holds garbage: decoding must fail.
fn bad_filter_page() -> Vec<u8> {
    let mut b = Builder::new();
    b.add("<< /Type /Catalog /Pages 2 0 R >>");
    b.add("<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    b.add("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>");
    b.add_stream_with(b"this is not deflated data", "/Filter /FlateDecode");
    b.add(FONT);
    b.build()
}

fn open(bytes: Vec<u8>) -> Document {
    Document::open(Arc::new(bytes)).expect("test pdf must open")
}

#[test]
fn faux_redaction_is_found() {
    let content = b"BT /F1 24 Tf 100 700 Td (SECRET DATA 123) Tj ET\n0 g\n100 688 220 32 re f\n";
    let findings = audit_redactions(&open(one_page(content, ""))).expect("audit must run");
    assert_eq!(findings.len(), 1, "{findings:?}");
    let f = &findings[0];
    assert_eq!(f.page, 0);
    assert_eq!(f.kind, FindingKind::CoveredText);
    assert!(f.covered_text.contains("SECRET"), "covered_text was {:?}", f.covered_text);
}

/// #9975: a finite edge too large to survive narrowing to f32 and rounding to 1/100 pt is reported
/// as the page edge on that side, like an infinite one; ordinary edges stay unchanged.
#[test]
fn reported_replaces_finite_edges_that_do_not_survive_f32_rounding() {
    let crop = [0.0, 0.0, 612.0, 792.0];
    let big = f32::MAX as f64 / 100.0 * 2.0;
    assert!((big as f32).is_finite() && !((big as f32) * 100.0).is_finite(), "fixture must be f32-finite but overflow rounding");
    assert_eq!(crate::reported([-big, 690.0, big, 720.0], crop), [0.0, 690.0, 612.0, 720.0]);
    assert_eq!(crate::reported([-big, 690.0, 300.0, 720.0], crop), [0.0, 690.0, 300.0, 720.0]);
    assert_eq!(crate::reported([100.0, 690.0, big, 720.0], crop), [100.0, 690.0, 612.0, 720.0]);
    assert_eq!(crate::reported([10.0, 20.0, 30.0, 40.0], crop), [10.0, 20.0, 30.0, 40.0]);
}

/// #9975: the same under a huge but finite scale: the finding still reports finite page edges.
#[test]
fn a_cover_with_huge_finite_edges_reports_the_page_edges() {
    let content = b"BT /F1 24 Tf 72 700 Td (SAMPLE) Tj ET\n0 g\nq 1e100 0 0 1 0 0 cm -10000000000 690 20000000000 30 re f Q\n";
    let findings = audit_redactions(&open(one_page(content, ""))).expect("audit must run");
    assert_eq!(findings.len(), 1, "{findings:?}");
    let f = &findings[0];
    assert_eq!(f.covered_text, "SAMPLE");
    assert_eq!((f.rect[0], f.rect[2]), (0.0, 612.0), "the oversized x edges are the page's");
    assert_eq!((f.rect[1], f.rect[3]), (690.0, 720.0), "the finite edges are the cover's");
}

/// #10034: nested same-winding rectangles in one fill cover the run once, whether or not an
/// unrelated non-rectangular subpath is in the same path; separate fills remain separate covers.
#[test]
fn nested_same_winding_rectangles_report_one_cover_with_or_without_a_triangle() {
    let text = "BT /F1 24 Tf 100 700 Td (SAMPLE NOTE 123) Tj ET\n0 g\n";
    for (name, path) in [
        ("nested only", "90 680 240 50 re 95 685 230 40 re f\n"),
        ("with triangle", "400 400 m 450 400 l 425 450 l h\n90 680 240 50 re 95 685 230 40 re f\n"),
    ] {
        let content = format!("{text}{path}");
        let findings = audit_redactions(&open(one_page(content.as_bytes(), ""))).expect("audit must run");
        assert_eq!(findings.len(), 1, "{name}: {findings:?}");
        assert_eq!(findings[0].covered_text, "SAMPLE NOTE 123", "{name}");
        assert_eq!(findings[0].rect, [90.0, 680.0, 330.0, 730.0], "{name}: keep the outer cover");
    }
    let separate = format!("{text}90 680 240 50 re f\n95 685 230 40 re f\n");
    let findings = audit_redactions(&open(one_page(separate.as_bytes(), ""))).expect("audit must run");
    assert_eq!(findings.len(), 2, "two separate fills are two covers, not deduplicated by text: {findings:?}");
}

/// The second rectangle is inside the first, but joins the third across the X. The fourth
/// splits the union into thin bands, none of which covers enough of the X on its own.
#[test]
fn a_contained_rectangle_can_join_its_neighbour_to_cover_text() {
    let content = b"BT /F1 13 Tf 100 300 Td (X) Tj ET\n0 g\n400 400 m 450 400 l 425 450 l h\n\
                    84 300 20 12 re 94 302 10 7 re 104 302 20 7 re 122 304 22 2 re f\n";
    let findings = audit_redactions(&open(one_page(content, ""))).expect("audit must run");
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(findings[0].covered_text, "X");
    assert_eq!(findings[0].rect, [94.0, 302.0, 124.0, 309.0]);
}

/// #9530: a cover whose x edges overflow to infinity under a huge scale still hides the text, and its finding reports
/// the page's edges there instead of infinities (which JSON writes as `null`).
#[test]
fn a_cover_with_infinite_edges_reports_the_page_edges() {
    let content = b"BT /F1 24 Tf 72 700 Td (SECRET) Tj ET\n0 g\nq 1e300 0 0 1 0 0 cm -10000000000 690 20000000000 30 re f Q\n";
    let findings = audit_redactions(&open(one_page(content, ""))).expect("audit must run");
    assert_eq!(findings.len(), 1, "{findings:?}");
    let f = &findings[0];
    assert_eq!(f.covered_text, "SECRET");
    assert!(f.rect.iter().all(|v| v.is_finite()), "every edge is a number: {:?}", f.rect);
    assert_eq!((f.rect[0], f.rect[2]), (0.0, 612.0), "the infinite x edges are the page's");
    assert_eq!((f.rect[1], f.rect[3]), (690.0, 720.0), "the finite edges are the cover's");
}

/// A cover with one infinite edge and its finite edge off the page keeps an ordered box.
#[test]
fn a_reported_rect_stays_ordered_when_the_finite_edge_is_off_the_page() {
    let crop = [0.0, 0.0, 612.0, 792.0];
    let inf = f64::INFINITY;
    assert_eq!(crate::reported([-inf, 690.0, -100.0, 720.0], crop), [-100.0, 690.0, -100.0, 720.0]);
    assert_eq!(crate::reported([700.0, 690.0, inf, 720.0], crop), [700.0, 690.0, 700.0, 720.0]);
    assert_eq!(crate::reported([-inf, 690.0, 300.0, 720.0], crop), [0.0, 690.0, 300.0, 720.0]);
    assert_eq!(crate::reported([-inf, -inf, inf, inf], crop), crop);
}

#[test]
fn identity_matrix_between_rectangle_and_fill_still_covers_text() {
    // A no-op `cm` inside the path must not drop the pending rectangle (#1333).
    for cover in [&b"0 g\n100 688 220 32 re 1 0 0 1 0 0 cm f\n"[..], b"0 g\n1 0 0 1 0 0 cm 100 688 220 32 re f\n"] {
        let mut content = b"BT /F1 24 Tf 100 700 Td (SECRET DATA 123) Tj ET\n".to_vec();
        content.extend_from_slice(cover);
        let findings = audit_redactions(&open(one_page(&content, ""))).expect("audit must run");
        assert_eq!(findings.len(), 1, "{:?}: {findings:?}", String::from_utf8_lossy(cover));
        assert_eq!(findings[0].kind, FindingKind::CoveredText);
        assert_eq!(findings[0].rect, [100.0, 688.0, 320.0, 720.0]);
        assert_eq!(findings[0].covered_text, "SECRET DATA 123");
    }
}

/// #9421: a subpath the audit cannot read as a rectangle still paints. Here a polygon with an
/// extra corner on its bottom edge, or a curved shape, lies over the text, and two rectangles
/// would cut a hole over it on their own. The text is painted over an odd number of times
/// (even-odd), or with a winding of one (nonzero), so it is hidden and must be found.
#[test]
fn a_hole_painted_over_by_a_subpath_that_is_no_rectangle_still_hides_the_text() {
    let text = "BT /F1 24 Tf 100 700 Td (SECRET DATA 123) Tj ET\n0 g\n";
    let polygon = "100 688 m 210 688 l 320 688 l 320 720 l 100 720 l h\n";
    let curve = "100 688 m 320 688 l 320 720 l 100 720 l 100 700 100 690 100 688 c h\n";
    for (shape, rects, fill) in [
        (polygon, "90 680 240 50 re 100 688 220 32 re", "f*"),
        (polygon, "90 680 240 50 re 320 688 -220 32 re", "f"),
        (curve, "90 680 240 50 re 100 688 220 32 re", "f*"),
    ] {
        // The shape first or last in the path: a fill paints it either way.
        for content in [format!("{text}{shape}{rects} {fill}\n"), format!("{text}{rects}\n{shape}{fill}\n")] {
            let findings = audit_redactions(&open(one_page(content.as_bytes(), ""))).expect("audit must run");
            // Both rectangles now count as painted, and each lies over the text.
            assert!(findings.iter().any(|f| f.covered_text.contains("SECRET")), "{content}: {findings:?}");
        }
    }
    // Three rectangles of different heights side by side cover a word together, though each
    // covers a third of it: a triangle elsewhere in the fill must not keep them apart.
    let side_by_side = "100 688 34 32 re 134 686 34 36 re 168 690 34 30 re";
    for shape in ["", "400 400 m 450 400 l 425 450 l h\n"] {
        let content = format!("{text}{side_by_side}\n{shape}f*\n");
        let findings = audit_redactions(&open(one_page(content.as_bytes(), ""))).expect("audit must run");
        assert!(findings.iter().any(|f| f.covered_text.contains("SECRET")), "{content}: {findings:?}");
    }
    // A big cover with a small box jutting out of its side: their union is cut into bands, each
    // too thin for the words the big one covers whole. Each rectangle still counts by itself.
    let content = format!("{text}100 688 220 32 re 90 700 20 10 re\n400 400 m 450 400 l 425 450 l h\nf\n");
    let findings = audit_redactions(&open(one_page(content.as_bytes(), ""))).expect("audit must run");
    assert!(findings.iter().any(|f| f.covered_text.contains("SECRET")), "{content}: {findings:?}");
    // Corners on one line enclose nothing, so they leave the hole as it is (mtlcl410's PDFBOX-770
    // page): a line drawn out and back, or three corners in a row.
    for flat in ["400 400 m 450 400 l 425 400 l h\n", "400 400 m 450 450 l 500 500 l h\n"] {
        let content = format!("{text}90 680 240 50 re 100 688 220 32 re\n{flat}f*\n");
        assert!(audit_redactions(&open(one_page(content.as_bytes(), ""))).expect("audit must run").is_empty(), "{content}");
    }
    // The same rectangles alone still leave the text in their hole.
    let content = format!("{text}90 680 240 50 re 100 688 220 32 re f*\n");
    assert!(audit_redactions(&open(one_page(content.as_bytes(), ""))).expect("audit must run").is_empty());
}

/// A polygon encloses an area unless every corner is on one line, whatever its signed area: the
/// two lobes of a figure eight cancel in a shoelace sum, yet both are painted (#9421).
#[test]
fn a_polygon_encloses_an_area_unless_its_corners_are_on_one_line() {
    use crate::cover::encloses_area;
    assert!(encloses_area(&[[400.0, 400.0], [450.0, 450.0], [450.0, 400.0], [400.0, 450.0]]), "figure eight");
    assert!(encloses_area(&[[0.0, 0.0], [10.0, 0.0], [5.0, 3.0]]), "triangle");
    assert!(!encloses_area(&[[400.0, 400.0], [450.0, 400.0], [425.0, 400.0]]), "out and back");
    assert!(!encloses_area(&[[400.0, 400.0], [450.0, 450.0], [500.0, 500.0]]), "three in a row");
    assert!(!encloses_area(&[[1.0, 1.0], [1.0, 1.0], [1.0, 1.0]]), "one point");
    assert!(!encloses_area(&[[0.0, 0.0], [5.0, 5.0]]), "one segment");
}

/// #9418: a cover drawn as many thin strips side by side in one fill hides the words as one
/// box does, however many strips there are. Each strip alone covers too little of a word.
#[test]
fn a_cover_of_a_hundred_thin_strips_is_found() {
    let mut content = b"BT /F1 24 Tf 100 700 Td (SECRET DATA 123) Tj ET\n0 g\n".to_vec();
    for i in 0..100 {
        content.extend_from_slice(format!("{} 688 2.25 32 re\n", 100.0 + 2.25 * f64::from(i)).as_bytes());
    }
    content.extend_from_slice(b"f\n");
    let findings = audit_redactions(&open(one_page(&content, ""))).expect("audit must run");
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert!(findings[0].covered_text.contains("SECRET"), "covered_text was {:?}", findings[0].covered_text);
}

/// #9418's own widths: a strip's right edge is `x + w` in floating point, the next one's left edge
/// is parsed from the file, and for most decimal widths the two differ by rounding noise.
#[test]
fn strips_with_inexact_decimal_widths_are_found_and_joined() {
    // Strip counts below and above the pair-by-pair limit, each long enough to cover the words.
    for (width, counts) in
        [(2.2, [30, 60, 100, 300]), (2.3, [30, 60, 100, 300]), (3.7, [30, 60, 100, 300]), (1.1, [60, 100, 300, 600]), (0.6, [100, 300, 600, 900])]
    {
        for count in counts {
            let mut content = b"BT /F1 24 Tf 100 700 Td (SECRET DATA 123) Tj ET\n0 g\n".to_vec();
            for i in 0..count {
                content.extend_from_slice(format!("{} 688 {width} 32 re\n", 100.0 + width * f64::from(i)).as_bytes());
            }
            content.extend_from_slice(b"f\n");
            let findings = audit_redactions(&open(one_page(&content, ""))).expect("audit must run");
            assert_eq!(findings.len(), 1, "{count} strips of {width}: {findings:?}");
            assert!(findings[0].covered_text.contains("SECRET"), "{count} strips of {width}: {:?}", findings[0].covered_text);
        }
    }
}

/// A staircase built against the sweep joins two pieces per round (one along x, one along y). The
/// sweep gives up once a round joins only a small share of the fill, so a page cannot make the
/// audit sort a large fill over and over: the staircase is left partly unjoined.
#[test]
fn a_staircase_does_not_keep_the_sweep_going() {
    let pieces: Vec<[f64; 4]> = (1..=40)
        .flat_map(|s| [[s as f64, 0.0, s as f64 + 1.0, s as f64], [0.0, s as f64, s as f64 + 1.0, s as f64 + 1.0]])
        .chain([[0.0, 0.0, 1.0, 1.0]])
        .collect();
    let count = pieces.len();
    let kept = crate::cover::join_touching(pieces);
    assert!(kept.len() < count, "the first round still joins");
    assert!(kept.len() > 1, "{} rectangles left", kept.len());
}

/// The join is a sweep, not a pass over every pair: tens of thousands of strips in a row join at
/// once, and so do rows of strips stacked into one block.
#[test]
fn touching_rectangles_join_in_rows_and_then_columns() {
    let row = |y: f64, n: usize| (0..n).map(move |i| [i as f64, y, i as f64 + 1.0, y + 1.0]);
    let started = std::time::Instant::now();
    assert_eq!(crate::cover::join_touching(row(0.0, 60_000).collect()), [[0.0, 0.0, 60_000.0, 1.0]]);
    assert!(started.elapsed() < std::time::Duration::from_secs(10), "a sweep, not every pair");
    // Ten rows of ten unit squares: rows first, then the rows of equal width into one block.
    let block: Vec<_> = (0..10).flat_map(|y| row(f64::from(y), 10)).collect();
    assert_eq!(crate::cover::join_touching(block), [[0.0, 0.0, 10.0, 10.0]]);
    // Thirteen pieces of a 6 x 6 square join into it pair by pair; sweeping rows and columns
    // alone would leave six pieces here, so a fill this small is joined pair by pair as before.
    let pieces = [
        [3, 5, 4, 6],
        [0, 0, 2, 4],
        [2, 0, 3, 6],
        [0, 4, 1, 6],
        [4, 4, 5, 5],
        [5, 1, 6, 6],
        [5, 0, 6, 1],
        [4, 0, 5, 1],
        [1, 4, 2, 6],
        [4, 1, 5, 3],
        [3, 0, 4, 5],
        [4, 3, 5, 4],
        [4, 5, 5, 6],
    ];
    let pieces = pieces.iter().map(|r| r.map(f64::from)).collect();
    assert_eq!(crate::cover::join_touching(pieces), [[0.0, 0.0, 6.0, 6.0]]);
    // Overlapping and touching join; a gap, or a different height, does not.
    let mut kept = crate::cover::join_touching(vec![[0.0, 0.0, 2.0, 1.0], [1.0, 0.0, 3.0, 1.0], [3.5, 0.0, 4.0, 1.0], [4.0, 0.0, 5.0, 2.0]]);
    kept.sort_by(|a, b| a.partial_cmp(b).expect("finite"));
    assert_eq!(kept, [[0.0, 0.0, 3.0, 1.0], [3.5, 0.0, 4.0, 1.0], [4.0, 0.0, 5.0, 2.0]]);
}

#[test]
fn clean_document_has_no_findings() {
    let content = b"BT /F1 24 Tf 100 700 Td (nothing hidden here) Tj ET\n";
    let findings = audit_redactions(&open(one_page(content, ""))).expect("audit must run");
    assert!(findings.is_empty(), "{findings:?}");
}

#[test]
fn black_box_without_text_is_not_a_finding() {
    // A filled rectangle with no text under it is decoration, not a faux redaction.
    let content = b"BT /F1 24 Tf 100 100 Td (far away) Tj ET\n0 g\n400 600 100 40 re f\n";
    let findings = audit_redactions(&open(one_page(content, ""))).expect("audit must run");
    assert!(findings.is_empty(), "{findings:?}");
}

#[test]
fn translucent_cover_is_not_flagged() {
    // A rectangle drawn with a translucent ExtGState does not hide the text.
    let content = b"/GS1 gs\nBT /F1 24 Tf 100 700 Td (SECRET DATA 123) Tj ET\n0 g\n100 688 220 32 re f\n";
    let page_extra = "/Resources << /Font << /F1 5 0 R >> /ExtGState << /GS1 6 0 R >> >>";
    let mut b = Builder::new();
    b.add("<< /Type /Catalog /Pages 2 0 R >>");
    b.add("<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    b.add(&format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R {page_extra} >>"));
    b.add_stream(content);
    b.add(FONT);
    b.add("<< /Type /ExtGState /ca 0.5 >>");
    let findings = audit_redactions(&open(b.build())).expect("audit must run");
    assert!(findings.is_empty(), "{findings:?}");
}

#[test]
fn unapplied_redact_mark_is_found() {
    let content = b"BT /F1 24 Tf 100 700 Td (DO NOT SHARE) Tj ET\n";
    let page_extra = "/Annots [6 0 R]";
    let mut b = Builder::new();
    b.add("<< /Type /Catalog /Pages 2 0 R >>");
    b.add("<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    b.add(&format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> {page_extra} >>"));
    b.add_stream(content);
    b.add(FONT);
    b.add("<< /Type /Annot /Subtype /Redact /Rect [95 685 305 725] /C [1 0 0] >>");
    let findings = audit_redactions(&open(b.build())).expect("audit must run");
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(findings[0].kind, FindingKind::UnappliedMark);
    assert!(findings[0].covered_text.contains("DO NOT SHARE"));
}

/// #2662: a box over one number of a long line hides a few percent of the line, and all of the
/// number. Found as a cover, and as an unapplied mark over the same word.
#[test]
fn a_cover_over_one_word_of_a_long_line_is_found() {
    // Helvetica 11: "The contract value is " ends near x 132, "98765" spans about 132-163.
    let line = b"BT /F1 11 Tf 30 100 Td (The contract value is 98765 and the rest of this long line continues here.) Tj ET
";
    let mut content = line.to_vec();
    content.extend_from_slice(
        b"0 g
131 96 33 14 re f
",
    );
    let findings = audit_redactions(&open(one_page(&content, ""))).expect("audit must run");
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(findings[0].kind, FindingKind::CoveredText);
    assert!(findings[0].covered_text.contains("98765"), "{findings:?}");

    let mut b = Builder::new();
    b.add("<< /Type /Catalog /Pages 2 0 R >>");
    b.add("<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    b.add("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> /Annots [6 0 R] >>");
    b.add_stream(line);
    b.add(FONT);
    b.add("<< /Type /Annot /Subtype /Redact /Rect [131 96 164 110] >>");
    let findings = audit_redactions(&open(b.build())).expect("audit must run");
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(findings[0].kind, FindingKind::UnappliedMark);
}

/// A box that only grazes the words beside it (less than half of each) is not a cover.
#[test]
fn a_box_grazing_a_word_is_not_flagged() {
    let content = b"BT /F1 11 Tf 30 100 Td (The contract value is 98765 and the rest of this long line continues here.) Tj ET
0 g
131 96 6 14 re f
";
    let findings = audit_redactions(&open(one_page(content, ""))).expect("audit must run");
    assert!(findings.is_empty(), "{findings:?}");
}

#[test]
fn opaque_filled_square_annotation_over_text_is_found() {
    let content = b"BT /F1 24 Tf 100 700 Td (SECRET DATA 123) Tj ET\n";
    let mut b = Builder::new();
    b.add("<< /Type /Catalog /Pages 2 0 R >>");
    b.add("<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    b.add("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> /Annots [6 0 R] >>");
    b.add_stream(content);
    b.add(FONT);
    b.add("<< /Type /Annot /Subtype /Square /Rect [95 685 325 725] /C [0 0 0] /IC [0 0 0] >>");
    let findings = audit_redactions(&open(b.build())).expect("audit must run");
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(findings[0].kind, FindingKind::CoveredText);
    assert_eq!(findings[0].rect, [95.0, 685.0, 325.0, 725.0]);
    assert_eq!(findings[0].covered_text, "SECRET DATA 123");
}

/// A Hidden Square (`/F 2`) is never drawn, so the text under it is not a finding.
#[test]
fn hidden_square_annotation_is_not_a_finding() {
    let content = b"BT /F1 24 Tf 100 700 Td (SECRET DATA 123) Tj ET\n";
    let mut b = Builder::new();
    b.add("<< /Type /Catalog /Pages 2 0 R >>");
    b.add("<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    b.add("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> /Annots [6 0 R] >>");
    b.add_stream(content);
    b.add(FONT);
    b.add("<< /Type /Annot /Subtype /Square /Rect [95 685 325 725] /C [0 0 0] /IC [0 0 0] /F 2 >>");
    let findings = audit_redactions(&open(b.build())).expect("audit must run");
    assert!(findings.is_empty(), "{findings:?}");
}

/// A NoView Square (`/F 32`) is never drawn on screen, so the text under it is not a finding.
#[test]
fn no_view_square_annotation_is_not_a_finding() {
    let content = b"BT /F1 24 Tf 100 700 Td (SECRET DATA 123) Tj ET\n";
    let mut b = Builder::new();
    b.add("<< /Type /Catalog /Pages 2 0 R >>");
    b.add("<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    b.add("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> /Annots [6 0 R] >>");
    b.add_stream(content);
    b.add(FONT);
    b.add("<< /Type /Annot /Subtype /Square /Rect [95 685 325 725] /C [0 0 0] /IC [0 0 0] /F 32 >>");
    let findings = audit_redactions(&open(b.build())).expect("audit must run");
    assert!(findings.is_empty(), "{findings:?}");
}

/// A Print-only Square (`/F 4`) is still drawn on screen, so the text under it is a finding.
#[test]
fn print_flag_square_annotation_is_still_a_finding() {
    let content = b"BT /F1 24 Tf 100 700 Td (SECRET DATA 123) Tj ET\n";
    let mut b = Builder::new();
    b.add("<< /Type /Catalog /Pages 2 0 R >>");
    b.add("<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    b.add("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> /Annots [6 0 R] >>");
    b.add_stream(content);
    b.add(FONT);
    b.add("<< /Type /Annot /Subtype /Square /Rect [95 685 325 725] /C [0 0 0] /IC [0 0 0] /F 4 >>");
    let findings = audit_redactions(&open(b.build())).expect("audit must run");
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(findings[0].kind, FindingKind::CoveredText);
}

/// A white filled Square annotation hides dark text as a white rectangle in the content does:
/// reported as hidden under white, not passed over by the contrast test.
#[test]
fn white_square_annotation_over_text_is_hidden_under_white() {
    let content = b"BT /F1 24 Tf 100 700 Td (SECRET DATA 123) Tj ET\n";
    let mut b = Builder::new();
    b.add("<< /Type /Catalog /Pages 2 0 R >>");
    b.add("<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    b.add("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> /Annots [6 0 R] >>");
    b.add_stream(content);
    b.add(FONT);
    b.add("<< /Type /Annot /Subtype /Square /Rect [95 685 325 725] /C [0 0 0] /IC [1 1 1] >>");
    let findings = audit_redactions(&open(b.build())).expect("audit must run");
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!((findings[0].kind.clone(), findings[0].rect), (FindingKind::HiddenUnderWhite, [95.0, 685.0, 325.0, 725.0]));
    assert_eq!(findings[0].covered_text, "SECRET DATA 123");
}

/// A Hidden or NoView `/Redact` mark is still an unapplied one: the flag hides the mark, the
/// text is untouched and extractable.
#[test]
fn hidden_redact_mark_is_still_unapplied() {
    for flags in ["/F 2", "/F 32"] {
        let content = b"BT /F1 24 Tf 100 700 Td (SECRET DATA 123) Tj ET\n";
        let mut b = Builder::new();
        b.add("<< /Type /Catalog /Pages 2 0 R >>");
        b.add("<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        b.add("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> /Annots [6 0 R] >>");
        b.add_stream(content);
        b.add(FONT);
        b.add(&format!("<< /Type /Annot /Subtype /Redact /Rect [95 685 325 725] {flags} >>"));
        let findings = audit_redactions(&open(b.build())).expect("audit must run");
        assert_eq!(findings.len(), 1, "{flags}: {findings:?}");
        assert_eq!(findings[0].kind, FindingKind::UnappliedMark, "{flags}");
        assert_eq!(findings[0].covered_text, "SECRET DATA 123");
    }
}

#[test]
fn background_before_text_is_not_flagged() {
    // An opaque dark rectangle painted *before* the text is a background, not a cover.
    let content = b"0 g\n100 688 220 32 re f\nBT /F1 24 Tf 100 700 Td (SECRET DATA 123) Tj ET\n";
    let findings = audit_redactions(&open(one_page(content, ""))).expect("audit must run");
    assert!(findings.is_empty(), "{findings:?}");
}

#[test]
fn light_shading_after_text_is_not_flagged() {
    // Light table-style shading painted after the text leaves it readable: not a cover.
    let content = b"BT /F1 24 Tf 100 700 Td (SECRET DATA 123) Tj ET\n0.9 g\n100 688 220 32 re f\n";
    let findings = audit_redactions(&open(one_page(content, ""))).expect("audit must run");
    assert!(findings.is_empty(), "{findings:?}");
}

#[test]
fn graphics_state_carries_across_streams() {
    // The first stream sets a white fill after the text; the second stream's rectangle over
    // the text is therefore white, not the default black: hidden under white, not a dark
    // cover. Without the carry fix the rectangle would default to black and flag as one.
    let s1 = b"BT /F1 24 Tf 100 700 Td (SECRET DATA 123) Tj ET\n1 g\n";
    let s2 = b"100 688 220 32 re f\n";
    let findings = audit_redactions(&open(two_streams(s1, s2))).expect("audit must run");
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(findings[0].kind, FindingKind::HiddenUnderWhite, "white, as the first stream set, not the default black");
}

#[test]
fn audit_fails_closed_on_undecodable_stream() {
    // A content stream that cannot be decoded is an audit error, never an empty finding list.
    let err = audit_redactions(&open(bad_filter_page())).expect_err("audit must fail closed");
    let msg = err.to_string();
    assert!(msg.contains("decoded"), "unexpected error: {msg}");
}

/// A form XObject that draws itself nests without end. The walk can't follow it to the bottom, so
/// the audit fails rather than report the page clean with a possible cover left unseen.
#[test]
fn self_drawing_form_fails_the_audit() {
    let mut b = Builder::new();
    b.add("<< /Type /Catalog /Pages 2 0 R >>");
    b.add("<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    b.add("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 6 0 R >> /XObject << /X 5 0 R >> >> >>");
    b.add_stream(b"BT /F1 24 Tf 100 700 Td (SECRET) Tj ET\n/X Do\n");
    b.add_stream_with(
        b"0 g\n100 688 220 32 re f\n/X Do\n",
        "/Type /XObject /Subtype /Form /BBox [0 0 612 792] /Resources << /XObject << /X 5 0 R >> >>",
    );
    b.add(FONT);
    let result = audit_redactions(&open(b.build()));
    assert!(matches!(result, Err(crate::AuditError::TooDeep)), "{result:?}");
}

/// An applied redaction leaves the words around it and a `TJ` adjustment over the gap where the
/// text was, then the redaction box. At the end of a line, the box covers most of the line's box
/// (which spans the gap) but none of its words: nothing is hidden, so nothing is flagged.
#[test]
fn applied_redaction_at_the_end_of_a_line_is_not_flagged() {
    let content = b"BT /F1 11 Tf 72 742 Td [(Mail the team:) -11354] TJ ET\n0 g\n144.138 739.8 121.814 11 re f\n";
    let findings = audit_redactions(&open(one_page(content, ""))).expect("audit must run");
    assert!(findings.is_empty(), "{findings:?}");
    // The same gap between two words, wider than the words beside it.
    let content = b"BT /F1 11 Tf 72 742 Td [(Card:) -14000 (ok)] TJ ET\n0 g\n101 739.8 150 11 re f\n";
    let findings = audit_redactions(&open(one_page(content, ""))).expect("audit must run");
    assert!(findings.is_empty(), "{findings:?}");
}

/// The control: the same box over text still drawn under it is a faux redaction, at the end of a
/// line as in the middle of a short one.
#[test]
fn faux_redaction_at_the_end_of_a_line_is_found() {
    let content = b"BT /F1 11 Tf 72 742 Td (Mail the team: someone@example.com) Tj ET\n0 g\n144.138 739.8 121.814 11 re f\n";
    let findings = audit_redactions(&open(one_page(content, ""))).expect("audit must run");
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(findings[0].covered_text, "Mail the team: someone@example.com");
    let content = b"BT /F1 11 Tf 72 742 Td [(Card:) -300 (4111111111111111) -300 (ok)] TJ ET\n0 g\n101 739.8 100 11 re f\n";
    let findings = audit_redactions(&open(one_page(content, ""))).expect("audit must run");
    assert_eq!(findings.len(), 1, "{findings:?}");
}

/// A cover over a short value after a long label hides less than 40% of the line's words, but the
/// whole of the words it covers, and most of the line's box: still a faux redaction. The value
/// follows the label in the same `TJ` after a wide gap, or in a second run moved by `Td`.
#[test]
fn faux_redaction_over_a_short_value_after_a_long_label_is_found() {
    let content = b"BT /F1 11 Tf 72 742 Td [(Social insurance number:) -8000 (123 456 789)] TJ ET\n0 g\n200 739.8 150 11 re f\n";
    let findings = audit_redactions(&open(one_page(content, ""))).expect("audit must run");
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(findings[0].covered_text, "Social insurance number: 123 456 789");
    let content = b"BT /F1 11 Tf 72 742 Td (Account:) Tj 70 0 Td (4111) Tj ET\n0 g\n115 739.8 55 11 re f\n";
    let findings = audit_redactions(&open(one_page(content, ""))).expect("audit must run");
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert!(findings[0].covered_text.contains("4111"), "{findings:?}");
}

/// Text set with a negative font size in a mirrored text matrix runs its glyphs backwards: a
/// cover over the address it draws is still found.
#[test]
fn faux_redaction_over_mirrored_text_is_found() {
    let content = b"BT /F1 -11 Tf -1 0 0 1 300 742 Tm (Mail the team: someone@example.com) Tj ET\n0 g\n365 733 130 14 re f\n";
    let findings = audit_redactions(&open(one_page(content, ""))).expect("audit must run");
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(findings[0].covered_text, "Mail the team: someone@example.com");
}

/// A cover over less than half a value must retain the historical line-box detection.
#[test]
fn faux_redaction_over_a_partial_value_after_a_long_label_is_found() {
    partial_value_is_found(false);
}

#[test]
fn faux_redaction_over_a_partial_value_after_a_long_label_on_a_rotated_page_is_found() {
    partial_value_is_found(true);
}

fn partial_value_is_found(rotated: bool) {
    let bytes = one_page(
        b"BT /F1 11 Tf 72 742 Td [(Social insurance number:) -8000 (123456789)] TJ ET\n0 g\n193 738 111 16 re f\n",
        if rotated { "/Rotate 90" } else { "" },
    );
    let findings = audit_redactions(&open(bytes)).expect("audit must run");
    assert_eq!(findings.len(), 1, "partial value, rotated={rotated}");
}

/// Keep the historic detections with several covers, lines and text-spacing states.
#[test]
fn faux_redactions_with_multiple_covers_lines_and_spacing_are_found() {
    // The second box of the first case hides most of the number (less than 40% of the line): a
    // finding of its own since covers are also measured per word (#2662).
    let cases: [(&[u8], usize); 4] = [
        (b"BT /F1 11 Tf 72 742 Td (Account: 123456789) Tj ET\n0 g\n72 738 65 16 re f\n140 738 40 16 re f\n", 2),
        (b"BT /F1 11 Tf 72 742 Td (Account: 123456789) Tj 0 -15 Td (Account: 987654321) Tj ET\n0 g\n115 723 100 30 re f\n", 1),
        (b"BT /F1 11 Tf 8 Tc 72 742 Td (Account: 1234) Tj ET\n0 g\n145 738 90 16 re f\n", 1),
        (b"BT /F1 11 Tf 250 Tz 72 742 Td (Account: 1234) Tj ET\n0 g\n100 738 160 16 re f\n", 1),
    ];
    for (content, expected) in cases {
        let findings = audit_redactions(&open(one_page(content, ""))).expect("audit must run");
        assert_eq!(findings.len(), expected, "{}: {findings:?}", String::from_utf8_lossy(content));
    }
}

#[test]
fn rectangle_drawn_as_a_path_covers_text_like_re() {
    // The same cover as `re`, built from `m`/`l` (closed with `h`, a repeated start point, or
    // only by the fill itself), or in a scaled user space: all are faux redactions (#1510).
    // So are `re` with a redundant `h`, and either path painted with `b`/`b*` (#1817).
    let covers: [&[u8]; 10] = [
        b"0 g\n100 688 220 32 re f\n",
        b"0 g\n100 688 220 32 re h f\n",
        b"0 g\n100 688 220 32 re b\n",
        b"0 g\n100 688 220 32 re h b*\n",
        b"0 g\n100 688 m 320 688 l 320 720 l 100 720 l b\n",
        b"0 g\n100 688 m 320 688 l 320 720 l 100 720 l h b*\n",
        b"0 g\n100 688 m 320 688 l 320 720 l 100 720 l h f\n",
        b"0 g\n100 688 m 320 688 l 320 720 l 100 720 l 100 688 l h f\n",
        b"0 g\n100 688 m 100 720 l 320 720 l 320 688 l f\n",
        b"0 g\nq 2 0 0 2 0 0 cm 50 344 m 160 344 l 160 360 l 50 360 l h f Q\n",
    ];
    for cover in covers {
        let mut content = b"BT /F1 24 Tf 100 700 Td (SECRET DATA 123) Tj ET\n".to_vec();
        content.extend_from_slice(cover);
        let findings = audit_redactions(&open(one_page(&content, ""))).expect("audit must run");
        assert_eq!(findings.len(), 1, "{:?}: {findings:?}", String::from_utf8_lossy(cover));
        assert_eq!(findings[0].kind, FindingKind::CoveredText);
        assert_eq!(findings[0].rect, [100.0, 688.0, 320.0, 720.0]);
        assert_eq!(findings[0].covered_text, "SECRET DATA 123");
    }
}

#[test]
fn non_rectangular_path_is_not_a_cover() {
    // Each path's bounding box covers the text, but the shape itself does not hide it all.
    let covers: [&[u8]; 7] = [
        // A triangle.
        b"0 g\n100 688 m 320 688 l 320 720 l h f\n",
        // A triangle painted with `b`, and a trapezoid with `b*`.
        b"0 g\n100 688 m 320 688 l 320 720 l b\n",
        b"0 g\n100 688 m 320 688 l 320 720 l 140 720 l b*\n",
        // A triangle, then a line from its start point after `h`: not a fourth corner.
        b"0 g\n100 688 m 320 688 l 320 720 l h 100 720 l f\n",
        // A trapezoid: four corners, one slanted side.
        b"0 g\n100 688 m 320 688 l 320 720 l 140 720 l h f\n",
        // A rectangle rotated 5 degrees about the text by the CTM.
        b"0 g\nq 0.9962 0.0872 -0.0872 0.9962 62.15 -15.63 cm 100 688 m 320 688 l 320 720 l 100 720 l h f Q\n",
        // Two subpaths filled together: even-odd leaves the inner one as a hole.
        b"0 g\n90 680 m 330 680 l 330 730 l 90 730 l h 100 688 m 320 688 l 320 720 l 100 720 l h f*\n",
    ];
    for cover in covers {
        let mut content = b"BT /F1 24 Tf 100 700 Td (SECRET DATA 123) Tj ET\n".to_vec();
        content.extend_from_slice(cover);
        let findings = audit_redactions(&open(one_page(&content, ""))).expect("audit must run");
        assert!(findings.is_empty(), "{:?}: {findings:?}", String::from_utf8_lossy(cover));
    }
}

#[test]
fn finding_kind_ids_are_stable() {
    // The string IDs are the crate's public vocabulary (CLI output, future machine-readable
    // formats). They must not change; add a variant instead of renaming.
    assert_eq!(FindingKind::CoveredText.id(), "covered-text");
    assert_eq!(FindingKind::UnappliedMark.id(), "unapplied-mark");
    assert_eq!(FindingKind::HiddenUnderWhite.id(), "hidden-under-white");
}

#[test]
fn covered_text_finding_is_fully_determined() {
    // Golden test: the whole finding, not just its presence, is pinned.
    let content = b"BT /F1 24 Tf 100 700 Td (SECRET DATA 123) Tj ET\n0 g\n100 688 220 32 re f\n";
    let findings = audit_redactions(&open(one_page(content, ""))).expect("audit must run");
    assert_eq!(
        findings,
        vec![AuditFinding {
            page: 0,
            kind: FindingKind::CoveredText,
            rect: [100.0, 688.0, 320.0, 720.0],
            covered_text: "SECRET DATA 123".to_string(),
        }]
    );
}

#[test]
fn unapplied_mark_finding_is_fully_determined() {
    // Golden test for the second finding class, with its exact mark rectangle.
    let content = b"BT /F1 24 Tf 100 700 Td (DO NOT SHARE) Tj ET\n";
    let page_extra = "/Annots [6 0 R]";
    let mut b = Builder::new();
    b.add("<< /Type /Catalog /Pages 2 0 R >>");
    b.add("<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    b.add(&format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> {page_extra} >>"));
    b.add_stream(content);
    b.add(FONT);
    b.add("<< /Type /Annot /Subtype /Redact /Rect [95 685 305 725] /C [1 0 0] >>");
    let findings = audit_redactions(&open(b.build())).expect("audit must run");
    assert_eq!(
        findings,
        vec![AuditFinding { page: 0, kind: FindingKind::UnappliedMark, rect: [95.0, 685.0, 305.0, 725.0], covered_text: "DO NOT SHARE".to_string() }]
    );
}

/// A page whose content draws a chain of `n` nested form XObjects. The innermost form draws
/// nothing, so a successful audit reports no findings.
fn nested_forms(n: usize) -> Vec<u8> {
    let mut b = Builder::new();
    b.add("<< /Type /Catalog /Pages 2 0 R >>");
    b.add("<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    // Object 3: page; object 4: content; objects 5..5+n: the form chain.
    b.add("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /XObject << /F1 5 0 R >> >> >>");
    b.add_stream(b"/F1 Do");
    for i in 1..=n {
        let obj = 4 + i;
        if i < n {
            let next = obj + 1;
            let name = format!("/F{}", i + 1);
            b.add_stream_with(
                format!("/{name} Do", name = &name[1..]).as_bytes(),
                &format!(
                    "/Type /XObject /Subtype /Form /BBox [0 0 612 792] /Resources << /XObject << /F{i} {next} 0 R >> >>",
                    i = i + 1,
                    next = next
                ),
            );
        } else {
            b.add_stream_with(b"q Q", "/Type /XObject /Subtype /Form /BBox [0 0 612 792]");
        }
        debug_assert_eq!(b.objects.len(), obj);
    }
    b.build()
}

#[test]
fn forms_nested_at_depth_limit_audit_clean() {
    // 32 nested forms is the deepest walk the audit follows: it must succeed and report
    // the page clean rather than fail.
    let findings = audit_redactions(&open(nested_forms(32))).expect("audit must run");
    assert!(findings.is_empty(), "{findings:?}");
}

#[test]
fn forms_nested_past_depth_limit_fail_closed() {
    // The 33rd nesting level cannot be followed: the audit fails rather than report the
    // page clean with a possible cover left unseen.
    let result = audit_redactions(&open(nested_forms(33)));
    assert!(matches!(result, Err(crate::AuditError::TooDeep)), "{result:?}");
}

#[test]
fn comment_across_streams_neither_invents_text_nor_a_cover() {
    let doc = open(two_streams(b"BT /F1 24 Tf 72 700 Td (Visible text) Tj ET % note", b"0 g 70 690 200 40 re f"));
    assert!(audit_redactions(&doc).unwrap().is_empty(), "commented cover must not be reported");
    let doc = open(two_streams(b"BT /F1 24 Tf 72 700 Td (Before comment) Tj ET % note", b"BT /F1 24 Tf 72 650 Td (After comment) Tj ET"));
    let text: String = pdfcraft_edit::text_lines(&doc, 0).unwrap().into_iter().map(|line| line.text).collect();
    assert!(!text.contains("After comment"), "editor exposed phantom text: {text}");
}

#[test]
fn reading_blocks_respect_stream_comments_and_split_operands() {
    let doc = open(two_streams(b"BT /F1 24 Tf 72 700 Td (Before comment) Tj ET % note", b"BT /F1 24 Tf 72 650 Td (After comment) Tj ET"));
    let text: String = pdfcraft_edit::reading_blocks(&doc, 0).unwrap().into_iter().map(|block| block.editor_text).collect();
    assert_eq!(text, "Before comment");
    let doc = open(two_streams(b"BT /F1 24 Tf 72 700 Td (Split operand)", b"Tj ET"));
    let text: String = pdfcraft_edit::reading_blocks(&doc, 0).unwrap().into_iter().map(|block| block.editor_text).collect();
    assert_eq!(text, "Split operand");
    // Marked content opened in one stream applies to text in the next: its /ActualText replaces
    // the glyphs, as when the streams are read joined.
    for (s1, s2) in [
        (b"BT /F1 24 Tf 72 700 Td /Span <</ActualText (Replacement text)".as_slice(), b">> BDC (Glyphs) Tj EMC ET".as_slice()),
        (b"BT /F1 24 Tf 72 700 Td /Span <</ActualText (Replacement text)>> BDC", b"(Glyphs) Tj EMC ET"),
    ] {
        let doc = open(two_streams(s1, s2));
        let text: String = pdfcraft_edit::reading_blocks(&doc, 0).unwrap().into_iter().map(|block| block.editor_text).collect();
        assert_eq!(text, "Replacement text", "{}", String::from_utf8_lossy(s1));
    }
}

/// #2385: a thick black stroke along the text (a "marker" line) paints the same rectangle a
/// filled one would, and a white one whites the text out; a hairline doesn't hide it, a
/// translucent stroke doesn't either, and a stroked rectangle only outlines.
#[test]
fn thick_stroke_over_text_is_a_cover() {
    let text = &b"BT /F1 14 Tf 72 700 Td (IBAN IT60X0542811101000000123456) Tj ET\n"[..];
    let audit = |cover: &[u8]| audit_redactions(&open(one_page(&[text, cover].concat(), ""))).expect("audit must run");
    let findings = audit(b"0 G 20 w 70 705 m 400 705 l S\n");
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!((findings[0].kind.clone(), findings[0].rect), (FindingKind::CoveredText, [70.0, 695.0, 400.0, 715.0]));
    assert!(findings[0].covered_text.contains("IBAN"), "{:?}", findings[0].covered_text);
    // Fill and stroke together. A vertical marker over most of the first word hides that word
    // (#2662), as a filled box there would; a narrow one over its first letter does not.
    assert_eq!(audit(b"0 G 20 w 70 705 m 400 705 l B\n").len(), 1);
    assert_eq!(audit(b"0 G 20 w 80 690 m 80 720 l S\n").len(), 1, "a vertical stroke over most of IBAN");
    assert!(audit(b"0 G 6 w 75 690 m 75 720 l S\n").is_empty(), "a vertical stroke hides only the first letter");
    for not_a_cover in [&b"0 G 1 w 70 705 m 400 705 l S\n"[..], b"0 G 20 w 70 695 330 20 re S\n"] {
        assert!(audit(not_a_cover).is_empty(), "{:?}", String::from_utf8_lossy(not_a_cover));
    }
    // A white marker whites the text out, like a white rectangle.
    let findings = audit(b"1 G 20 w 70 705 m 400 705 l S\n");
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(findings[0].kind, FindingKind::HiddenUnderWhite);
    // A translucent stroke (`/CA`) is not a cover; `/ca` does not apply to strokes.
    let content = [&b"BT /F1 14 Tf 72 700 Td (IBAN IT60X0542811101000000123456) Tj ET\n"[..], b"/GS1 gs 0 G 20 w 70 705 m 400 705 l S\n"].concat();
    for (state, found) in [("<< /Type /ExtGState /CA 0.5 >>", 0), ("<< /Type /ExtGState /ca 0.5 >>", 1)] {
        let mut b = Builder::new();
        b.add("<< /Type /Catalog /Pages 2 0 R >>");
        b.add("<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        b.add("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> /ExtGState << /GS1 6 0 R >> >> >>");
        b.add_stream(&content);
        b.add(FONT);
        b.add(state);
        assert_eq!(audit_redactions(&open(b.build())).expect("audit must run").len(), found, "{state}");
    }
}

/// #10235: a marker stroke coloured with `CS` and `SC`/`SCN` is judged by that colour, read in
/// the stroking colour space as `sc`/`scn` are read in the `cs` one; a colour that cannot be
/// worked out is taken as black. `Q` restores the stroking space, and `CS` and `cs` set only
/// their own side.
#[test]
fn stroke_colour_set_in_a_colour_space_is_read() {
    let text = "BT /F1 14 Tf 72 700 Td (IBAN IT60X0542811101000000123456) Tj ET\n";
    let marker = "32 w 70 705 m 400 705 l S\n";
    let kinds = |content: &str| -> Vec<FindingKind> {
        let findings = audit_redactions(&open(one_page(format!("{text}{content}").as_bytes(), ""))).expect("audit must run");
        findings.into_iter().map(|f| f.kind).collect()
    };
    // Dark: reported, whatever operators set the colour. A light earlier `G` doesn't linger.
    for dark in [
        "0 0 0 RG",
        "0 G",
        "0 0 0 1 K",
        "/DeviceRGB CS 0 0 0 SC",
        "/DeviceRGB CS 0 0 0 SCN",
        "/DeviceGray CS 0 SCN",
        "/DeviceCMYK CS 0 0 0 1 SC",
        "/DeviceRGB CS",
        "/Pattern CS /P1 SCN",
        "/NoSuchSpace CS 0.8 SC",
    ] {
        assert_eq!(kinds(&format!("0.8 G {dark} {marker}")), [FindingKind::CoveredText], "{dark}");
    }
    // Light: a pale grey stroke leaves the text readable; a white one whites it out.
    for light in ["0.8 G", "0 G /DeviceRGB CS .8 .8 .8 SC", "0 G /DeviceGray CS .8 SCN", "0 G /Pattern cs /DeviceRGB CS .8 .8 .8 SC"] {
        assert!(kinds(&format!("{light} {marker}")).is_empty(), "{light}");
    }
    assert_eq!(kinds(&format!("0 G /DeviceRGB CS 1 1 1 SC {marker}")), [FindingKind::HiddenUnderWhite]);
    // `Q` puts back the stroking space `q` saved: here RGB, so the three values read as pale.
    assert!(kinds(&format!("0 G /DeviceRGB CS q /Pattern CS Q .8 .8 .8 SC {marker}")).is_empty());
    // `CS` leaves the fill space alone: a pale grey `sc` box is still read as grey.
    assert!(kinds("0.8 g /DeviceRGB CS 0.8 sc 70 695 330 20 re f\n").is_empty());
}

/// #2385: a black, opaque Highlight annotation over the text hides it like a cover; a yellow one
/// or a translucent one doesn't, and a hidden one isn't drawn at all.
#[test]
fn black_highlight_annotation_over_text_is_a_cover() {
    let content = b"BT /F1 14 Tf 72 700 Td (IBAN IT60X0542811101000000123456) Tj ET\n";
    let audit = |extra: &str| {
        let mut b = Builder::new();
        b.add("<< /Type /Catalog /Pages 2 0 R >>");
        b.add("<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        b.add("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> /Annots [6 0 R] >>");
        b.add_stream(content);
        b.add(FONT);
        b.add(&format!("<< /Type /Annot /Subtype /Highlight /Rect [70 695 400 715] /F 4 /QuadPoints [70 715 400 715 70 695 400 695] {extra} >>"));
        audit_redactions(&open(b.build())).expect("audit must run")
    };
    let findings = audit("/C [0 0 0]");
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!((findings[0].kind.clone(), findings[0].rect), (FindingKind::CoveredText, [70.0, 695.0, 400.0, 715.0]));
    assert!(findings[0].covered_text.contains("IBAN"), "{:?}", findings[0].covered_text);
    assert_eq!(audit("/C [0]").len(), 1, "a gray level");
    for not_a_cover in ["/C [1 1 0]", "/C [0 0 0] /CA 0.5", "/C [0 0 0] /F 2", ""] {
        assert!(audit(not_a_cover).is_empty(), "{not_a_cover}");
    }
}

/// #2385: an opaque white rectangle painted after dark text makes it invisible, the way a form is
/// "whited out"; that is its own kind, apart from the dark covers, so callers can decide. Light
/// shading (`0.9 g`) stays unflagged, as before.
#[test]
fn white_rectangle_over_text_is_reported_as_hidden_under_white() {
    let text = &b"BT /F1 14 Tf 72 700 Td (IBAN IT60X0542811101000000123456) Tj ET\n"[..];
    let audit = |cover: &[u8]| audit_redactions(&open(one_page(&[text, cover].concat(), ""))).expect("audit must run");
    let findings = audit(b"1 g 70 695 330 20 re f\n");
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!((findings[0].kind.clone(), findings[0].rect), (FindingKind::HiddenUnderWhite, [70.0, 695.0, 400.0, 715.0]));
    assert_eq!(findings[0].kind.clone().id(), "hidden-under-white");
    assert!(findings[0].covered_text.contains("IBAN"), "{:?}", findings[0].covered_text);
    assert!(audit(b"0.9 g 70 695 330 20 re f\n").is_empty(), "shading");
    assert!(
        audit(b"1 g 70 695 330 20 re f BT /F1 14 Tf 72 700 Td (IBAN IT60X0542811101000000123456) Tj ET\n").len() == 1,
        "the second copy of the text is drawn after the white"
    );
}

/// One page with `content` and `/ExtGState << /GS1 6 0 R /GS2 7 0 R >>` holding `states`.
fn page_with_states(content: &[u8], states: [&str; 2]) -> Vec<u8> {
    let mut b = Builder::new();
    b.add("<< /Type /Catalog /Pages 2 0 R >>");
    b.add("<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    b.add("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> /ExtGState << /GS1 6 0 R /GS2 7 0 R >> >> >>");
    b.add_stream(content);
    b.add(FONT);
    for s in states {
        b.add(s);
    }
    b.build()
}

/// A `gs` sets only the parameters its dictionary names: `/LW` is the line width as `w` is, and
/// an alpha it leaves out keeps the value an earlier `gs` set (ISO 32000-2 §8.4.5).
#[test]
fn ext_gstate_sets_line_width_and_keeps_omitted_alphas() {
    let text = &b"BT /F1 14 Tf 72 700 Td (IBAN IT60X0542811101000000123456) Tj ET\n"[..];
    let audit = |cover: &[u8], states| audit_redactions(&open(page_with_states(&[text, cover].concat(), states))).expect("audit must run");
    let findings = audit(b"/GS1 gs 0 G 70 705 m 400 705 l S\n", ["<< /LW 20 >>", "<< >>"]);
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!((findings[0].kind.clone(), findings[0].rect), (FindingKind::CoveredText, [70.0, 695.0, 400.0, 715.0]));
    assert!(audit(b"/GS1 gs /GS2 gs 0 G 20 w 70 705 m 400 705 l S\n", ["<< /CA 0.5 >>", "<< /ca 0.5 >>"]).is_empty(), "/CA 0.5 still applies");
    assert!(audit(b"/GS1 gs /GS2 gs 0 g 70 695 330 20 re f\n", ["<< /ca 0.5 >>", "<< /LW 20 >>"]).is_empty(), "/ca 0.5 still applies");
}

/// The line width is measured across the stroke after the CTM: under `4 0 0 1 0 0 cm` a
/// horizontal stroke keeps its width and a vertical one is four times as wide.
#[test]
fn stroke_width_follows_a_non_uniform_ctm_across_the_segment() {
    let text = &b"BT /F1 14 Tf 72 700 Td (IBAN IT60X0542811101000000123456) Tj ET\n"[..];
    let audit = |cover: &[u8]| audit_redactions(&open(one_page(&[text, cover].concat(), ""))).expect("audit must run");
    let rects = |cover: &[u8]| audit(cover).into_iter().map(|f| f.rect).collect::<Vec<_>>();
    assert_eq!(rects(b"q 4 0 0 1 0 0 cm 0 G 20 w 17.5 705 m 100 705 l S Q\n"), [[70.0, 695.0, 400.0, 715.0]]);
    assert_eq!(rects(b"q 4 0 0 1 0 0 cm 0 G 5 w 20 690 m 20 720 l S Q\n"), [[70.0, 690.0, 90.0, 720.0]]);
}

/// A round or projecting square cap (`1 J`, `2 J`, or `/LC` in an ExtGState) paints half the
/// line width past each end of the stroke, so the text under a cap is hidden too; a butt cap
/// (the default, and `0 J` again) paints none. Under a CTM the cap is the pen's extent along
/// the stroke: four times the width under `4 0 0 1 0 0 cm`, `sqrt 2` times it under a shear.
#[test]
fn stroke_caps_lengthen_the_cover() {
    let text = &b"BT /F1 14 Tf 72 700 Td (IBAN IT60X0542811101000000123456) Tj ET\n"[..];
    let rects = |cover: &[u8]| {
        audit_redactions(&open(one_page(&[text, cover].concat(), ""))).expect("audit must run").into_iter().map(|f| f.rect).collect::<Vec<_>>()
    };
    assert_eq!(rects(b"0 G 20 w 80 705 m 400 705 l S\n"), [[80.0, 695.0, 400.0, 715.0]], "butt");
    assert_eq!(rects(b"0 G 1 J 20 w 80 705 m 400 705 l S\n"), [[70.0, 695.0, 410.0, 715.0]], "round");
    assert_eq!(rects(b"0 G 2 J 20 w 80 705 m 400 705 l S\n"), [[70.0, 695.0, 410.0, 715.0]], "projecting square");
    assert_eq!(rects(b"0 G 1 J 0 J 20 w 80 705 m 400 705 l S\n"), [[80.0, 695.0, 400.0, 715.0]], "butt again");
    assert_eq!(rects(b"0 G 1 J 20 w 80 700 m 80 720 l S\n"), [[70.0, 690.0, 90.0, 730.0]], "vertical");
    assert_eq!(rects(b"q 4 0 0 1 0 0 cm 0 G 1 J 20 w 20 705 m 100 705 l S Q\n"), [[40.0, 695.0, 440.0, 715.0]], "scaled along the stroke");
    let [sheared] = rects(b"q 1 0 1 1 0 0 cm 0 G 1 J 20 w -625 705 m -305 705 l S Q\n")[..] else { panic!("one cover") };
    let want = [80.0 - 10.0 * 2f64.sqrt(), 695.0, 400.0 + 10.0 * 2f64.sqrt(), 715.0];
    assert!(sheared.iter().zip(want).all(|(a, b)| (a - b).abs() < 1e-6), "sheared: {sheared:?} vs {want:?}");
    // The cap is state like the width: `/LC` sets it, a `gs` without it leaves it, `Q` restores it.
    let states = |cover: &[u8], states| {
        audit_redactions(&open(page_with_states(&[text, cover].concat(), states)))
            .expect("audit must run")
            .into_iter()
            .map(|f| f.rect)
            .collect::<Vec<_>>()
    };
    assert_eq!(states(b"/GS1 gs /GS2 gs 0 G 80 705 m 400 705 l S\n", ["<< /LC 1 /LW 20 >>", "<< >>"]), [[70.0, 695.0, 410.0, 715.0]]);
    assert_eq!(rects(b"q 1 J Q 0 G 20 w 80 705 m 400 705 l S\n"), [[80.0, 695.0, 400.0, 715.0]], "restored");
    // The cap alone can hide a word: with butt caps the stroke stops short of IBAN, the round cap reaches it.
    let hidden = |cover: &[u8]| {
        audit_redactions(&open(one_page(&[text, cover].concat(), "")))
            .expect("audit must run")
            .into_iter()
            .map(|f| f.covered_text)
            .collect::<Vec<_>>()
    };
    assert!(hidden(b"0 G 30 w 20 705 m 84 705 l S\n").is_empty(), "butt: under a third of IBAN");
    assert_eq!(hidden(b"0 G 1 J 30 w 20 705 m 84 705 l S\n"), ["IBAN IT60X0542811101000000123456"], "the cap reaches over most of IBAN");
}

/// A white cover is `hidden-under-white` whatever the text's color: white text on a dark page,
/// whited out, is not a dark cover just because text and cover have no contrast.
#[test]
fn white_cover_over_white_text_is_hidden_under_white() {
    let content = b"0 g 0 0 612 792 re f\n1 g BT /F1 14 Tf 72 700 Td (IBAN IT60X0542811101000000123456) Tj ET\n1 g 70 695 330 20 re f\n";
    let findings = audit_redactions(&open(one_page(content, ""))).expect("audit must run");
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!((findings[0].kind.clone(), findings[0].rect), (FindingKind::HiddenUnderWhite, [70.0, 695.0, 400.0, 715.0]));
}

/// A highlight paints its `/QuadPoints`, not its `/Rect`: a line inside the rectangle but
/// outside every quadrilateral is not hidden. Without `/QuadPoints` the `/Rect` is used.
#[test]
fn highlight_covers_its_quad_points_not_its_rect() {
    let content = b"BT /F1 14 Tf 72 700 Td (IBAN IT60X0542811101000000123456) Tj 0 -30 Td (Account holder Jane Doe) Tj ET\n";
    let audit = |quads: &str| {
        let mut b = Builder::new();
        b.add("<< /Type /Catalog /Pages 2 0 R >>");
        b.add("<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        b.add("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> /Annots [6 0 R] >>");
        b.add_stream(content);
        b.add(FONT);
        b.add(&format!("<< /Type /Annot /Subtype /Highlight /Rect [70 660 400 715] /C [0 0 0] {quads} >>"));
        audit_redactions(&open(b.build())).expect("audit must run")
    };
    let findings = audit("/QuadPoints [70 715 400 715 70 695 400 695]");
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(findings[0].covered_text, "IBAN IT60X0542811101000000123456");
    assert_eq!(audit("")[0].covered_text, "IBAN IT60X0542811101000000123456 Account holder Jane Doe");
}

/// A highlight reports the words under its quadrilaterals, not the words its `/Rect` spans: a
/// `/Rect` over two lines with quads on part of one reports that part (#4164 for marks with
/// several areas).
#[test]
fn highlight_reports_the_words_under_its_quad_points() {
    let audit = |quads: &str| {
        let mut b = Builder::new();
        b.add("<< /Type /Catalog /Pages 2 0 R >>");
        b.add("<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        b.add("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> /Annots [6 0 R] >>");
        b.add_stream(
            b"BT /F1 24 Tf 100 700 Td (SECRET) Tj ET
BT /F1 24 Tf 200 700 Td (tail) Tj ET
BT /F1 24 Tf 100 660 Td (Jane) Tj ET
",
        );
        b.add(FONT);
        b.add(&format!("<< /Type /Annot /Subtype /Highlight /Rect [98 650 260 720] /C [0 0 0] /QuadPoints [{quads}] >>"));
        audit_redactions(&open(b.build())).expect("audit must run")
    };
    let secret = "98 720 192 720 98 688 192 688";
    let jane = "98 680 160 680 98 650 160 650";
    for (quads, covered) in [(secret.to_owned(), "SECRET"), (format!("{secret} {jane}"), "SECRET Jane")] {
        let findings = audit(&quads);
        assert_eq!(
            findings.iter().map(|f| (f.rect, f.covered_text.as_str())).collect::<Vec<_>>(),
            [([98.0, 650.0, 260.0, 720.0], covered)],
            "{quads}"
        );
    }
}

/// The current path is not graphics state: a rectangle built before `Q` and filled after it
/// paints the box, so it is a cover.
#[test]
fn rectangle_filled_after_restore_is_a_cover() {
    let content = b"BT /F1 24 Tf 100 700 Td (SECRET DATA 123) Tj ET\n0 g\nq 100 688 220 32 re Q f\n";
    let findings = audit_redactions(&open(one_page(content, ""))).expect("audit must run");
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert!(findings[0].covered_text.contains("SECRET"), "{findings:?}");
}

/// A `/Subtype` may be an indirect reference to the name, like any other value: a `/Redact`
/// annotation and a covering form XObject named that way are still checked.
#[test]
fn indirect_subtype_is_resolved() {
    let mut b = Builder::new();
    b.add("<< /Type /Catalog /Pages 2 0 R >>");
    b.add("<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    b.add("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> /Annots [6 0 R] >>");
    b.add_stream(b"BT /F1 24 Tf 100 700 Td (DO NOT SHARE) Tj ET\n");
    b.add(FONT);
    b.add("<< /Type /Annot /Subtype 7 0 R /Rect [95 685 305 725] >>");
    b.add("/Redact");
    let findings = audit_redactions(&open(b.build())).expect("audit must run");
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(findings[0].kind, FindingKind::UnappliedMark);

    let mut b = Builder::new();
    b.add("<< /Type /Catalog /Pages 2 0 R >>");
    b.add("<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    b.add("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 6 0 R >> /XObject << /X 5 0 R >> >> >>");
    b.add_stream(b"BT /F1 24 Tf 100 700 Td (SECRET) Tj ET\n/X Do\n");
    b.add_stream_with(b"0 g\n100 688 220 32 re f\n", "/Type /XObject /Subtype 7 0 R /BBox [0 0 612 792]");
    b.add(FONT);
    b.add("/Form");
    let findings = audit_redactions(&open(b.build())).expect("audit must run");
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(findings[0].kind, FindingKind::CoveredText);
}

/// Text drawn after a cover on the same baseline joins the covered text in one line. The cover
/// still hides the words painted before it.
#[test]
fn later_text_on_the_line_does_not_clear_an_earlier_cover() {
    let content = b"0 g\nBT /F1 24 Tf 100 700 Td (SECRET) Tj ET\n98 688 94 32 re f\nBT /F1 24 Tf 200 700 Td (tail) Tj ET\n";
    let doc = open(one_page(content, ""));
    let lines = pdfcraft_edit::text_lines(&doc, 0).expect("text");
    assert_eq!(lines.len(), 1, "the runs join one line: {:?}", lines.iter().map(|l| &l.text).collect::<Vec<_>>());
    let findings = audit_redactions(&doc).expect("audit must run");
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert!(findings[0].covered_text.contains("SECRET"), "{findings:?}");
}

/// #4164: a cover over part of a line reports the words under it, not the words of the same
/// line painted beside it, which stay visible.
#[test]
fn covered_text_leaves_out_the_words_beside_the_cover() {
    let covered = |content: &[u8]| {
        let findings = audit_redactions(&open(one_page(content, ""))).expect("audit must run");
        findings.into_iter().map(|f| f.covered_text).collect::<Vec<_>>()
    };
    assert_eq!(covered(b"0 g\nBT /F1 24 Tf 100 700 Td (SECRET) Tj ET\n98 688 94 32 re f\nBT /F1 24 Tf 200 700 Td (tail) Tj ET\n"), ["SECRET"]);
    // A word shown in two runs with nothing between them stays one word (review on #4198).
    assert_eq!(covered(b"0 g\nBT /F1 24 Tf 100 700 Td (SE) Tj (CRET) Tj ET\n98 688 94 32 re f\nBT /F1 24 Tf 200 700 Td (tail) Tj ET\n"), ["SECRET"]);

    // The same for an unapplied redaction mark over the first run only. A mark over both runs
    // reports both, with the space the line has between them (`tail` is set apart here).
    for (rect, expected) in [("[98 688 192 720]", "SECRET"), ("[98 688 310 720]", "SECRET tail")] {
        let mut b = Builder::new();
        b.add("<< /Type /Catalog /Pages 2 0 R >>");
        b.add("<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        b.add("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> /Annots [6 0 R] >>");
        b.add_stream(b"BT /F1 24 Tf 100 700 Td (SECRET) Tj ET\nBT /F1 24 Tf 250 700 Td (tail) Tj ET\n");
        b.add(FONT);
        b.add(&format!("<< /Type /Annot /Subtype /Redact /Rect {rect} >>"));
        let findings = audit_redactions(&open(b.build())).expect("audit must run");
        assert_eq!(findings.iter().map(|f| (f.kind.clone(), f.covered_text.as_str())).collect::<Vec<_>>(), [(FindingKind::UnappliedMark, expected)]);
    }
}

/// Hindi drawn in visual order (ि before its consonant) is put into typing order for reading. A
/// cover over some of the line's words still reports those words only, also when a neighbour is
/// drawn by several runs (review on #10518).
#[test]
fn covered_text_in_a_visual_order_indic_line_leaves_out_the_words_beside_the_cover() {
    // Every glyph is 10 wide: A ब, B ि, E ा, F क, G त, M द, N न.
    let covered = |shows: &str, from: u32, to: u32| {
        let mut b = Builder::new();
        b.add("<< /Type /Catalog /Pages 2 0 R >>");
        b.add("<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        b.add("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>");
        b.add_stream(format!("0 g BT /F1 20 Tf 100 700 Td {shows} ET {} 690 {} 30 re f", 100 + from, to - from).as_bytes());
        b.add(&format!(
            "<< /Type /Font /Subtype /Type1 /BaseFont /ABCDEF+NotoSansDevanagari-Regular /FirstChar 32 /LastChar 90 /Widths [{}] /ToUnicode 6 0 R >>",
            "500 ".repeat(59)
        ));
        b.add_stream(
            b"/CIDInit /ProcSet findresource begin 12 dict begin begincmap /CMapType 2 def 1 begincodespacerange <00> <FF> endcodespacerange \
              9 beginbfchar <5A> <092800200915> <20> <0020> <41> <092C> <42> <093F> <45> <093E> <46> <0915> <47> <0924> <4D> <0926> <4E> <0928> endbfchar endcmap end end",
        );
        let findings = audit_redactions(&open(b.build())).expect("audit must run");
        findings.into_iter().map(|f| f.covered_text).collect::<Vec<_>>()
    };
    let (kitab, din, kan) = ("किताब", "दिन", "कन");
    // One run per word: किताब, दिन, कन.
    let words = "(BFGEA) Tj ( BMN) Tj ( FN) Tj";
    assert_eq!(covered(words, 0, 50), [kitab]);
    assert_eq!(covered(words, 60, 90), [din]);
    assert_eq!(covered(words, 100, 120), [kan]);
    assert_eq!(covered(words, 60, 120), [format!("{din} {kan}")]);
    // दिन drawn by two runs, which also draw its neighbours.
    let split = "(BFGEA B) Tj (MN FN) Tj";
    assert_eq!(covered(split, 0, 50), [kitab]);
    assert_eq!(covered(split, 60, 90), [din]);
    assert_eq!(covered(split, 100, 120), [kan]);
    // A run per glyph.
    let glyphs = "(B) Tj (F) Tj (G) Tj (E) Tj (A) Tj ( ) Tj (B) Tj (M) Tj (N) Tj ( ) Tj (F) Tj (N) Tj";
    assert_eq!(covered(glyphs, 0, 50), [kitab]);
    assert_eq!(covered(glyphs, 60, 90), [din]);
    assert_eq!(covered(glyphs, 100, 120), [kan]);
    // A positioning jump back inside a word gives it two boxes. दिन in two runs, with the jump in the
    // second: ि 60-70, द 70-80, न 74-84, कन 94-114.
    let jump = "(BFGEA B) Tj [(M) 300 (N FN)] TJ";
    assert_eq!(covered(jump, 0, 50), [kitab]);
    assert_eq!(covered(jump, 60, 84), [din]);
    assert_eq!(covered(jump, 60, 70), [din]);
    assert_eq!(covered(jump, 94, 114), [kan]);
    // The jump in the first run, in किताब: कि 0-20, ताब 14-44, ि 54-64, दन 64-84, कन 94-114.
    let jump = "[(BF) 300 (GEA B)] TJ (MN FN) Tj";
    assert_eq!(covered(jump, 0, 44), [kitab]);
    assert_eq!(covered(jump, 54, 84), [din]);
    assert_eq!(covered(jump, 94, 114), [kan]);
    // Z draws the end of दिन and all of कन as one glyph, "न क": no box is कन's own. The runs stay as
    // drawn, and a cover over किताब still reports no neighbour of them.
    let glyph = "(BFGEA ) Tj (B) Tj (MZ) Tj";
    assert_eq!(covered(glyph, 0, 50), [kitab]);
    assert_eq!(covered(glyph, 60, 70), ["\u{093F}"]);
}

/// Many covers over the same long line repeat its text in every finding: a small file must not
/// expand into an unbounded report. Past the budget the audit fails rather than truncate.
#[test]
fn covered_text_across_findings_is_bounded() {
    let text = "X".repeat(60_000);
    let mut content = format!("BT /F1 1 Tf 0 700 Td ({text}) Tj ET\n0 g\n").into_bytes();
    for i in 0..1_200 {
        content.extend_from_slice(format!("-{i} 690 50000 20 re f\n").as_bytes());
    }
    let result = audit_redactions(&open(one_page(&content, "")));
    assert!(matches!(result, Err(crate::AuditError::PartialOutput { findings }) if !findings.is_empty()));
}

/// #10677: distant page decoration must leave room to report a genuine cover.
#[test]
fn distant_covers_do_not_spend_the_whole_page_cost() {
    let mut content = b"BT /F1 12 Tf 72 700 Td (SECRET VALUE) Tj ET\n".to_vec();
    content.extend_from_slice(&b"0 g 0 0 10 10 re f\n".repeat(20));
    content.extend_from_slice(b"0 g 70 690 120 30 re f\n");
    let doc = open(one_page(&content, ""));
    let limits = crate::Limits { comparisons: 23, covered_text: usize::MAX };
    let findings = crate::audit(&doc, limits).expect("20 bounds checks, one check of the line's box and two words");
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0].covered_text, "SECRET VALUE");
}

/// #10677: one word in a far corner (a drawing's title block) stretches the text's bounds over the
/// whole page. The shapes between it and the rest of the text are still near no line, so they
/// must not use up the budget and lose the genuine cover.
#[test]
fn covers_between_distant_lines_do_not_spend_the_whole_page_cost() {
    let mut content = b"BT /F1 2 Tf 10 780 Td 2.4 TL\n".to_vec();
    for _ in 0..100 {
        content.extend_from_slice(format!("({}) Tj T*\n", "w ".repeat(100)).as_bytes());
    }
    content.extend_from_slice(b"ET\nBT /F1 12 Tf 560 20 Td (SCALE) Tj ET\n0 g\n");
    for i in 0..6_000 {
        content.extend_from_slice(format!("{} {} 1 1 re f\n", 10 + 3 * (i % 100), 100 + 3 * (i / 100)).as_bytes());
    }
    content.extend_from_slice(b"555 15 50 16 re f\n");
    let findings = audit_redactions(&open(one_page(&content, ""))).expect("within the budget");
    assert_eq!(findings.iter().map(|f| (f.rect, f.covered_text.as_str())).collect::<Vec<_>>(), [([555.0, 15.0, 605.0, 31.0], "SCALE")]);
}

/// Covers compared against lines are bounded per page, so content that is quadratic in its
/// covers and lines fails the audit instead of running for hours. A line near a cover costs one
/// comparison per word: 20 thin covers across 20 two-word lines are 800, and finding the lines
/// near each cover is 2 more.
#[test]
fn cover_and_line_comparisons_are_bounded() {
    let mut content = Vec::new();
    for i in 0..20 {
        content.extend_from_slice(format!("BT /F1 12 Tf 72 {} Td (Line {i}) Tj ET\n", 700 - 14 * i).as_bytes());
    }
    for _ in 0..20 {
        content.extend_from_slice(b"1 g 73 430 1 290 re f\n");
    }
    let doc = open(one_page(&content, ""));
    let limits = crate::Limits { comparisons: 839, covered_text: usize::MAX };
    assert!(matches!(crate::audit(&doc, limits), Err(crate::AuditError::TooManyComparisons)));
    let limits = crate::Limits { comparisons: 840, covered_text: usize::MAX };
    assert!(crate::audit(&doc, limits).expect("within the budget").is_empty());
}

/// A highlight is compared with the page once per quad, so it is charged once per quad: one
/// annotation with a few hundred thousand `/QuadPoints` must not be checked for the price of one
/// cover (review on #2408). 20 thin quads across 20 two-word lines are 800, plus 25 to find the
/// lines near them (400 boxes); the `/Rect` alone is 40, plus 2.
#[test]
fn a_highlights_quads_count_against_the_comparison_bound() {
    let mut content = Vec::new();
    for i in 0..20 {
        content.extend_from_slice(format!("BT /F1 12 Tf 72 {} Td (Line {i}) Tj ET\n", 700 - 14 * i).as_bytes());
    }
    let audit = |quads: usize, comparisons: usize| {
        let mut b = Builder::new();
        b.add("<< /Type /Catalog /Pages 2 0 R >>");
        b.add("<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        b.add("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> /Annots [6 0 R] >>");
        b.add_stream(&content);
        b.add(FONT);
        let quads = "73 720 74 720 73 430 74 430 ".repeat(quads);
        b.add(&format!("<< /Type /Annot /Subtype /Highlight /Rect [73 430 74 720] /C [0 0 0] /QuadPoints [{quads}] >>"));
        crate::audit(&open(b.build()), crate::Limits { comparisons, covered_text: usize::MAX })
    };
    assert!(matches!(audit(20, 824), Err(crate::AuditError::TooManyComparisons)));
    assert!(audit(20, 825).expect("within the budget").is_empty());
    assert!(matches!(audit(0, 41), Err(crate::AuditError::TooManyComparisons)));
    assert!(audit(0, 42).expect("within the budget").is_empty());
}

/// A run that draws no word still costs a comparison: the covered text walks every run of a
/// covered line, so a word followed by many `( ) Tj` must not be checked for free (review on
/// #4198).
#[test]
fn runs_without_words_count_against_the_comparison_bound() {
    let mut content = b"BT /F1 24 Tf 100 700 Td (SECRET) Tj".to_vec();
    content.extend_from_slice(&b" ( ) Tj".repeat(50));
    content.extend_from_slice(
        b" ET
0 g
98 688 94 32 re f
",
    );
    let doc = open(one_page(&content, ""));
    let lines = pdfcraft_edit::glyph_text_lines(&doc, &pdfcraft_model::pages(&doc)[0]).expect("text");
    assert_eq!(lines.iter().map(|l| (l.ink.len(), l.runs().count())).collect::<Vec<_>>(), [(1, 51)]);
    // Plus the check of the line's box, and the hidden line's text, read once to copy it.
    let text = 1 + lines[0].text.len() / crate::TEXT_BYTES_PER_COMPARISON;
    let limits = crate::Limits { comparisons: 50 + text, covered_text: usize::MAX };
    assert!(matches!(crate::audit(&doc, limits), Err(crate::AuditError::TooManyComparisons)));
    let limits = crate::Limits { comparisons: 51 + text, covered_text: usize::MAX };
    assert_eq!(crate::audit(&doc, limits).expect("within the budget").len(), 1);
}

/// Covered text is document text: a document whose permissions withhold copying reports where
/// its covers are but not what they hide, unless it was opened with the owner password.
#[test]
fn copy_restricted_documents_withhold_covered_text() {
    let content = b"BT /F1 24 Tf 100 700 Td (SECRET DATA 123) Tj ET\n0 g\n100 688 220 32 re f\n";
    let mut doc = open(one_page(content, ""));
    doc.set_encryption(&pdfcraft_cos::NewEncryption {
        algorithm: pdfcraft_cos::Algorithm::Aes256,
        user_password: "",
        owner_password: "owner",
        permissions: -1 ^ 0b1_0000,
        encrypt_metadata: true,
        seed: [7; 32],
    })
    .expect("encrypt");
    let bytes = Arc::new(pdfcraft_cos::write_full(&doc, &Default::default()).expect("save"));
    let user = Document::open_with_password(bytes.clone(), None).expect("open");
    let findings = audit_redactions(&user).expect("audit must run");
    assert_eq!(findings.len(), 1, "the cover is still reported: {findings:?}");
    assert_eq!(findings[0].covered_text, "");
    // The output bound counts the text reported and the finding's record, so withheld text
    // costs only the record.
    let record = std::mem::size_of::<AuditFinding>();
    let nothing = crate::Limits { comparisons: usize::MAX, covered_text: record };
    assert_eq!(crate::audit(&user, nothing).expect("withheld text is not output").len(), 1);
    let none = crate::Limits { covered_text: record - 1, ..nothing };
    assert!(matches!(crate::audit(&user, none), Err(crate::AuditError::TooMuchOutput)));
    let owner = Document::open_with_password(bytes, Some("owner")).expect("open");
    let findings = audit_redactions(&owner).expect("audit must run");
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(findings[0].covered_text, "SECRET DATA 123");
    let exact = crate::Limits { comparisons: usize::MAX, covered_text: "SECRET DATA 123".len() + record };
    assert!(crate::audit(&owner, exact).is_ok());
    let short = crate::Limits { covered_text: exact.covered_text - 1, ..exact };
    assert!(matches!(crate::audit(&owner, short), Err(crate::AuditError::TooMuchOutput)));
}

/// Withheld text is never assembled: covers over one long line would otherwise copy the line once
/// per cover, a volume neither the comparison nor the output bound charges.
#[test]
fn withheld_covered_text_is_not_assembled() {
    const PAGE: [f64; 4] = [0.0, 0.0, 612.0, 792.0];
    let doc = open(one_page(b"BT /F1 24 Tf 100 700 Td (SECRET DATA 123) Tj ET\n", ""));
    let lines = pdfcraft_edit::text_lines(&doc, 0).expect("text");
    let mut budget = crate::Budget { limits: crate::Limits::DEFAULT, comparisons: 0, lines: Vec::new(), text_bounds: None, covered_text: 0 };
    budget.start_page(&lines);
    let withheld = budget.hidden_text(&lines, false, &[PAGE], |_| true, |_, _| panic!("the text must not be copied")).expect("within the budget");
    assert_eq!(withheld.map(|t| t.capacity()), Some(0), "a finding, with no text built for it");
    assert_eq!(budget.hidden_text(&lines, false, &[PAGE], |_| false, |_, _| panic!("the text must not be copied")).expect("within the budget"), None);
    let copied =
        budget.hidden_text(&lines, true, &[PAGE], |_| true, |line, out| crate::covered_words(&[PAGE], line, out)).expect("within the budget");
    assert_eq!(copied.as_deref(), Some("SECRET DATA 123"));
}

/// `/ActualText` is metadata the file's author controls: an empty or substitute replacement must
/// not hide the glyphs a cover sits on.
#[test]
fn a_cover_over_text_with_empty_or_substitute_actual_text_is_found() {
    for actual in ["()", "(nothing here)"] {
        let content =
            format!("/Span << /ActualText {actual} >> BDC\nBT /F1 24 Tf 100 700 Td (SECRET DATA 123) Tj ET\nEMC\n0 g\n100 688 220 32 re f\n");
        let findings = audit_redactions(&open(one_page(content.as_bytes(), ""))).expect("audit must run");
        assert_eq!(findings.len(), 1, "{actual}: {findings:?}");
        assert!(findings[0].covered_text.contains("SECRET"), "{actual}: covered_text was {:?}", findings[0].covered_text);
    }
}

#[test]
fn repeated_stream_references_share_one_decode_budget() {
    use pdfcraft_cos::{Dict, Document, Object, Stream};
    // One 1 MiB stream of spaces (a kilobyte on disk), named 300 times: by the page's /Contents,
    // and by 300 draws of a form holding it.
    let mut doc = Document::new_empty();
    let spaces = doc.add(Stream::flate(Dict::new(), &vec![b' '; 1 << 20]));
    let contents: Dict = [(b"Contents".to_vec(), Object::Array(vec![Object::Ref(spaces); 300]))].into_iter().collect();
    assert!(crate::cover::filled_rects(&doc, &contents, &Default::default(), [0.0, 0.0, 612.0, 792.0]).is_err(), "repeated content streams");

    let form_dict: Dict = [(b"Subtype".to_vec(), Object::Name(b"Form".to_vec()))].into_iter().collect();
    let form = doc.add(Stream::flate(form_dict, &vec![b' '; 1 << 20]));
    let draws = doc.add(Stream::from_raw(Dict::new(), "/X Do ".repeat(300).into_bytes()));
    let xobjects: Dict = [(b"X".to_vec(), Object::Ref(form))].into_iter().collect();
    let resources: Dict = [(b"XObject".to_vec(), Object::Dict(xobjects))].into_iter().collect();
    let page: Dict = [(b"Contents".to_vec(), Object::Ref(draws)), (b"Resources".to_vec(), Object::Dict(resources))].into_iter().collect();
    assert!(crate::cover::filled_rects(&doc, &page, &Default::default(), [0.0, 0.0, 612.0, 792.0]).is_err(), "repeated form draws");
}

#[test]
fn form_entries_past_the_page_allowance_fail_the_audit() {
    use pdfcraft_cos::{Dict, Document, Object, Stream};
    // An empty form decodes to no bytes, so only the count of entries bounds drawing it again.
    let mut doc = Document::new_empty();
    let form_dict: Dict = [(b"Subtype".to_vec(), Object::Name(b"Form".to_vec()))].into_iter().collect();
    let form = doc.add(Stream::from_raw(form_dict, Vec::new()));
    let draws = doc.add(Stream::from_raw(Dict::new(), "/X Do ".repeat(pdfcraft_cos::MAX_PAGE_FORMS + 1).into_bytes()));
    let xobjects: Dict = [(b"X".to_vec(), Object::Ref(form))].into_iter().collect();
    let resources: Dict = [(b"XObject".to_vec(), Object::Dict(xobjects))].into_iter().collect();
    let page: Dict = [(b"Contents".to_vec(), Object::Ref(draws)), (b"Resources".to_vec(), Object::Dict(resources))].into_iter().collect();
    assert!(matches!(crate::cover::filled_rects(&doc, &page, &Default::default(), [0.0, 0.0, 612.0, 792.0]), Err(crate::AuditError::TooManyForms)));
}

/// One fill of rectangles side by side hides the word they span, though each alone covers a quarter
/// of it.
#[test]
fn rectangles_of_one_fill_side_by_side_cover_a_word_together() {
    let content = "BT /F1 24 Tf 100 700 Td (SECRET DATA 123) Tj ET\n0 g\n95 688 50 32 re 145 688 50 32 re 195 688 50 32 re 245 688 50 32 re f\n";
    let findings = audit_redactions(&open(one_page(content.as_bytes(), ""))).expect("audit must run");
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(findings[0].covered_text, "SECRET DATA 123");
}

/// A page of far more rectangles in one path than the audit compares is refused before they are all
/// kept, not after.
#[test]
fn a_path_of_a_million_rectangles_is_refused_before_it_is_kept() {
    let mut content = b"0 g\n".to_vec();
    for _ in 0..70_000 {
        content.extend_from_slice(b"1 1 2 2 re\n");
    }
    content.extend_from_slice(b"f\n");
    let doc = open(one_page(&content, ""));
    let page = pdfcraft_model::pages(&doc).remove(0).dict;
    assert!(matches!(
        crate::cover::filled_rects(&doc, &page, &Default::default(), [0.0, 0.0, 612.0, 792.0]),
        Err(crate::AuditError::TooManyComparisons)
    ));
}

/// The path bound holds for closed `m`/`l` rectangles too, but only a fill that would keep them
/// is refused: a clip or an unfilled path of as many rectangles costs the page nothing.
#[test]
fn the_path_bound_counts_closed_quads_and_only_when_filled() {
    let quads = "1 1 m 3 1 l 3 2 l 1 2 l h\n".repeat(70_000);
    let page_of = |content: String| {
        let doc = open(one_page(content.as_bytes(), ""));
        let page = pdfcraft_model::pages(&doc).remove(0).dict;
        (doc, page)
    };
    let (doc, page) = page_of(format!("0 g\n{quads}f\n"));
    assert!(matches!(
        crate::cover::filled_rects(&doc, &page, &Default::default(), [0.0, 0.0, 612.0, 792.0]),
        Err(crate::AuditError::TooManyComparisons)
    ));
    for tail in ["W n", "n", "S"] {
        let (doc, page) = page_of(format!("0 g\n{}{tail}\n", "1 1 2 2 re\n".repeat(70_000)));
        assert!(
            crate::cover::filled_rects(&doc, &page, &Default::default(), [0.0, 0.0, 612.0, 792.0]).expect("nothing is filled").0.is_empty(),
            "{tail}"
        );
    }
}

/// A closed rectangle stays a cover when a segment or curve starts the next subpath, as the
/// renderer fills it.
#[test]
fn a_closed_quad_is_a_cover_when_a_line_or_curve_follows_it() {
    let quad = "100 688 m 320 688 l 320 720 l 100 720 l h";
    for next in ["100 688 100 688 100 688 c", "0 0 l", "100 688 100 688 v", "100 688 100 688 y"] {
        let content = format!("BT /F1 24 Tf 100 700 Td (SECRET DATA 123) Tj ET\n0 g\n{quad} {next} f\n");
        let findings = audit_redactions(&open(one_page(content.as_bytes(), ""))).expect("audit must run");
        assert_eq!(findings.len(), 1, "{next}: {findings:?}");
    }
}

/// `cm` takes its matrix from the last six operands, as the renderer does.
#[test]
fn cm_with_surplus_operands_is_read_from_the_end() {
    let content = "BT /F1 24 Tf 100 700 Td (SECRET DATA 123) Tj ET\n0 g\n9 1 0 0 1 0 600 cm 100 88 220 32 re f\n";
    let findings = audit_redactions(&open(one_page(content.as_bytes(), ""))).expect("audit must run");
    assert_eq!(findings.len(), 1, "{findings:?}");
}

/// A fill whose overlaps take more grid work than the page's bound fails the audit, naming that
/// bound.
#[test]
fn grid_work_past_the_page_bound_is_refused() {
    let mut work = usize::MAX;
    let rects = vec![([0.0, 0.0, 2.0, 2.0], 1), ([1.0, 1.0, 3.0, 3.0], -1)];
    let result = crate::cover::painted(rects, true, &mut work);
    assert!(matches!(result, Err(crate::AuditError::TooMuchPathWork)), "{result:?}");
}

/// A whole fill's union only refines the covers its rectangles already give, so when the page's
/// allowance is spent it keeps the rectangles instead of failing the audit. The page counts whole
/// fills apart from the other fills, which keep their full allowance.
#[test]
fn a_whole_fill_past_the_page_bound_keeps_its_rectangles() {
    let rects = vec![([0.0, 0.0, 2.0, 2.0], 1), ([1.0, 1.0, 3.0, 3.0], 1)];
    let mut work = usize::MAX / 2;
    let result = crate::cover::painted_whole(rects.clone(), &mut work).expect("no error");
    assert_eq!(result, vec![[0.0, 0.0, 2.0, 2.0], [1.0, 1.0, 3.0, 3.0]]);
    assert_eq!(work, usize::MAX / 2);
    let mut work = 0;
    crate::cover::painted_whole(rects, &mut work).expect("no error");
    assert!(work > 0);
}

/// The renderer takes an operator's operands from the end and ignores surplus ones before them:
/// `0 1 g` paints white, `1 0 g` black. The audit reads the same operand, so surplus operands do
/// not turn a black cover white, or a white one black.
#[test]
fn surplus_gray_operands_are_read_from_the_end() {
    for (fill, expected) in [("1 0 g", FindingKind::CoveredText), ("0 1 g", FindingKind::HiddenUnderWhite)] {
        let content = format!("BT /F1 24 Tf 100 700 Td (SECRET DATA 123) Tj ET\n{fill}\n100 688 220 32 re f\n");
        let findings = audit_redactions(&open(one_page(content.as_bytes(), ""))).expect("audit must run");
        assert_eq!(findings.len(), 1, "{fill}: {findings:?}");
        assert_eq!(findings[0].kind, expected, "{fill}: {findings:?}");
    }
}

/// `Do` and `gs` act on their last operand: a surplus name before it must not make the audit
/// inspect another form or graphics state than the one the page draws with.
#[test]
fn surplus_name_operands_are_read_from_the_end() {
    let page = |content: &[u8]| {
        let mut b = Builder::new();
        b.add("<< /Type /Catalog /Pages 2 0 R >>");
        b.add("<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        b.add(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> \
             /XObject << /Empty 6 0 R /Cover 7 0 R >> /ExtGState << /Clear << /ca 0.2 >> /Solid << /ca 1 >> >> >> >>",
        );
        b.add_stream(content);
        b.add(FONT);
        b.add_stream_with(b"", "/Type /XObject /Subtype /Form /BBox [0 0 612 792]");
        b.add_stream_with(b"0 g\n100 688 220 32 re f\n", "/Type /XObject /Subtype /Form /BBox [0 0 612 792]");
        b.build()
    };
    let text = "BT /F1 24 Tf 100 700 Td (SECRET DATA 123) Tj ET\n";
    for (draw, expected) in [
        ("/Empty /Cover Do", 1),
        ("/Cover /Empty Do", 0),
        ("/Clear /Solid gs 0 g 100 688 220 32 re f", 1),
        ("/Solid /Clear gs 0 g 100 688 220 32 re f", 0),
    ] {
        let findings = audit_redactions(&open(page(format!("{text}{draw}\n").as_bytes()))).expect("audit must run");
        assert_eq!(findings.len(), expected, "{draw}: {findings:?}");
    }
}

/// One fill paints every subpath of its path: a cover drawn before another rectangle in the
/// same path is still a cover, however the rectangles are drawn.
#[test]
fn every_rectangle_in_a_compound_path_is_a_cover() {
    let covers: [&[u8]; 4] = [
        b"0 g\n100 688 220 32 re 400 100 10 10 re f\n",
        b"0 g\n100 688 220 32 re 400 100 10 10 re f*\n",
        b"0 g\n100 688 m 320 688 l 320 720 l 100 720 l h 400 100 10 10 re f\n",
        b"0 g\n100 688 220 32 re 400 100 m 410 100 l 410 110 l 400 110 l h f\n",
    ];
    for cover in covers {
        let mut content = b"BT /F1 24 Tf 100 700 Td (SECRET DATA 123) Tj ET\n".to_vec();
        content.extend_from_slice(cover);
        let findings = audit_redactions(&open(one_page(&content, ""))).expect("audit must run");
        assert_eq!(findings.len(), 1, "{:?}: {findings:?}", String::from_utf8_lossy(cover));
        assert_eq!(findings[0].rect, [100.0, 688.0, 320.0, 720.0], "{:?}", String::from_utf8_lossy(cover));
        assert_eq!(findings[0].covered_text, "SECRET DATA 123");
    }
}

/// Where compound subpaths overlap, the fill rule decides what is painted: a hole the even-odd
/// rule, or a subpath winding the other way under the nonzero rule, cuts out of a cover leaves the
/// text in it visible, while the same rectangles winding one way under the nonzero rule paint
/// their union.
#[test]
fn holes_in_a_compound_path_are_not_covers() {
    let outer = "90 680 240 50 re";
    let cases: [(String, usize); 4] = [
        // Even-odd: the inner rectangle is a hole.
        (format!("{outer} 100 688 220 32 re f*"), 0),
        // Nonzero, inner drawn clockwise (negative width): a hole.
        (format!("{outer} 320 688 -220 32 re f"), 0),
        // Nonzero, both counterclockwise: the union, the outer frame and all, is painted.
        (format!("{outer} 100 688 220 32 re f"), 1),
        // A cover beside the hole is still found.
        (format!("{outer} 100 688 220 32 re 100 600 220 32 re f*"), 1),
    ];
    for (path, expected) in cases {
        let content = format!("BT /F1 24 Tf 100 700 Td (SECRET DATA 123) Tj ET\nBT /F1 24 Tf 100 610 Td (OTHER) Tj ET\n0 g\n{path}\n");
        let findings = audit_redactions(&open(one_page(content.as_bytes(), ""))).expect("audit must run");
        assert_eq!(findings.len(), expected, "{path}: {findings:?}");
    }
}

/// The painted region of a compound path, rectangle by rectangle: an even-odd frame is four
/// strips around its hole.
#[test]
fn an_even_odd_frame_paints_four_strips() {
    let mut work = 0;
    let frame = vec![([0.0, 0.0, 10.0, 10.0], 1), ([2.0, 2.0, 8.0, 8.0], 1)];
    let mut strips = crate::cover::painted(frame, true, &mut work).expect("within the bound");
    strips.sort_by(|a, b| a.partial_cmp(b).expect("finite"));
    assert_eq!(strips, [[0.0, 0.0, 10.0, 2.0], [0.0, 2.0, 2.0, 8.0], [0.0, 8.0, 10.0, 10.0], [8.0, 2.0, 10.0, 8.0]]);
    assert!(work > 0);
}

/// A `gs` whose dictionary has no `/ca` leaves the fill alpha as it was: a translucent box drawn
/// after it is no cover.
#[test]
fn a_gs_without_ca_keeps_the_current_alpha() {
    let mut b = Builder::new();
    b.add("<< /Type /Catalog /Pages 2 0 R >>");
    b.add("<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    b.add(
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> \
         /ExtGState << /Clear << /ca 0.2 >> /NoCa << /LW 2 >> >> >> >>",
    );
    b.add_stream(b"BT /F1 24 Tf 100 700 Td (SECRET DATA 123) Tj ET\n/Clear gs /NoCa gs 0 g 100 688 220 32 re f\n");
    b.add(FONT);
    let findings = audit_redactions(&open(b.build())).expect("audit must run");
    assert!(findings.is_empty(), "{findings:?}");
}

/// A rectangle under a shear is kept as its bounding box, which overstates a hole it cuts: text
/// under the frame's real ink, inside the inner box's bounds, is still reported.
#[test]
fn a_skewed_hole_does_not_hide_text_under_the_frame() {
    // Shear x by 0.1 y: at y = 715 the real inner edge is at x = 171.5, its bounding box starts
    // at 168.8. The text sits between them, under the frame's ink.
    let content = b"BT /F1 4 Tf 169.3 715 Td (I) Tj ET\n0 g 1 0 0.1 1 0 0 cm 90 680 240 50 re 100 688 220 32 re f*\n";
    let findings = audit_redactions(&open(one_page(content, ""))).expect("audit must run");
    // Both rectangles now count as painted, so each reports the text it covers.
    assert!(!findings.is_empty() && findings.iter().all(|f| f.covered_text == "I"), "{findings:?}");
}

#[test]
fn sc_scn_fills_inherited_form_resources_and_translucent_squares_are_handled() {
    for set_dark in ["/DeviceGray cs 0 sc", "/DeviceRGB cs 0 0 0 scn", "/DeviceCMYK cs 0 0 0 1 sc", "/Indexed /DeviceRGB 1 <FFFFFF000000> cs 1 sc"] {
        let content = format!("BT /F1 24 Tf 100 700 Td (SECRET) Tj ET\n1 g\n{set_dark}\n98 688 94 32 re f\n");
        let findings = audit_redactions(&open(one_page(content.as_bytes(), ""))).expect("audit must run");
        assert_eq!(findings.len(), 1, "{set_dark}: {findings:?}");
        assert_eq!(findings[0].covered_text, "SECRET");
    }

    // Named /ColorSpace resource entry for /Indexed and unsupported colour spaces leaving a dark fill intact.
    let mut b = Builder::new();
    b.add("<< /Type /Catalog /Pages 2 0 R >>");
    b.add("<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    b.add("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> /ColorSpace << /CS1 [/Indexed /DeviceRGB 1 <FFFFFF000000>] >> >> >>");
    b.add_stream(b"BT /F1 24 Tf 100 700 Td (SECRET) Tj ET\n1 g\n/CS1 cs 1 sc\n98 688 94 32 re f\n");
    b.add(FONT);
    let findings = audit_redactions(&open(b.build())).expect("audit must run");
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(findings[0].covered_text, "SECRET");

    let unsupported = b"BT /F1 24 Tf 100 700 Td (SECRET) Tj ET\n0 g\n/UnknownCS cs 1 sc\n98 688 94 32 re f\n";
    let findings = audit_redactions(&open(one_page(unsupported, ""))).expect("audit must run");
    assert_eq!(findings.len(), 1, "unsupported cs leaves dark fill intact: {findings:?}");

    // A form XObject without its own /Resources inherits the enclosing page/form resources
    // (ISO 32000-2 §8.10.2), so a nested form drawn from it is still audited.
    let mut b = Builder::new();
    b.add("<< /Type /Catalog /Pages 2 0 R >>");
    b.add("<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    b.add("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> /XObject << /Outer 6 0 R /Inner 7 0 R >> >> >>");
    b.add_stream(b"BT /F1 24 Tf 100 700 Td (SECRET) Tj ET\n/Outer Do\n");
    b.add(FONT);
    b.add_stream_with(b"/Inner Do\n", "/Type /XObject /Subtype /Form /BBox [0 0 612 792]");
    b.add_stream_with(b"0 g\n98 688 94 32 re f\n", "/Type /XObject /Subtype /Form /BBox [0 0 612 792]");
    let findings = audit_redactions(&open(b.build())).expect("audit must run");
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(findings[0].covered_text, "SECRET");

    // A /Square annotation without /AP and with non-stroking opacity /ca < 1.0 is translucent,
    // whereas one with /AP ignores /ca per ISO 32000-2 §12.5.5.
    let mut b = Builder::new();
    b.add("<< /Type /Catalog /Pages 2 0 R >>");
    b.add("<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    b.add("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> /Annots [6 0 R] >>");
    b.add_stream(b"BT /F1 24 Tf 100 700 Td (SECRET) Tj ET\n");
    b.add(FONT);
    b.add("<< /Type /Annot /Subtype /Square /Rect [95 685 200 725] /IC [0 0 0] /ca 0.5 >>");
    let findings = audit_redactions(&open(b.build())).expect("audit must run");
    assert!(findings.is_empty(), "{findings:?}");

    let mut b = Builder::new();
    b.add("<< /Type /Catalog /Pages 2 0 R >>");
    b.add("<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    b.add("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> /Annots [6 0 R] >>");
    b.add_stream(b"BT /F1 24 Tf 100 700 Td (SECRET) Tj ET\n");
    b.add(FONT);
    b.add("<< /Type /Annot /Subtype /Square /Rect [95 685 200 725] /IC [0 0 0] /ca 0.5 /AP << /N 7 0 R >> >>");
    b.add_stream_with(b"0 g\n0 0 105 40 re f\n", "/Type /XObject /Subtype /Form /BBox [0 0 105 40]");
    let findings = audit_redactions(&open(b.build())).expect("audit must run");
    assert_eq!(findings.len(), 1, "{findings:?}");
}

/// A square whose appearance paints with a translucent fill is no cover whichever keys carry
/// the opacity, and one whose appearance paints opaque is, whatever `/ca` says; without an
/// appearance the fill's opacity is `/ca`, and `/CA` alone is the border's.
#[test]
fn square_cover_follows_what_its_appearance_paints() {
    let audit_square = |annot: &str, appearance: Option<(&str, &str)>| {
        let mut b = Builder::new();
        b.add("<< /Type /Catalog /Pages 2 0 R >>");
        b.add("<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        b.add("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> /Annots [6 0 R] >>");
        b.add_stream(b"BT /F1 24 Tf 100 700 Td (SECRET) Tj ET\n");
        b.add(FONT);
        b.add(annot);
        if let Some((content, resources)) = appearance {
            b.add_stream_with(content.as_bytes(), &format!("/Type /XObject /Subtype /Form /BBox [0 0 105 40] /Resources << {resources} >>"));
            // Object 8, for an appearance that draws an image.
            b.add_stream_with(&[0], "/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8");
        }
        audit_redactions(&open(b.build())).expect("audit must run")
    };
    let translucent = ("/GS0 gs 0 g 0 0 105 40 re f\n", "/ExtGState << /GS0 << /ca 0.3 /CA 0.3 >> >>");
    for keys in ["/ca 0.3", "/CA 0.3", "/CA 0.3 /ca 0.3"] {
        let annot = format!("<< /Type /Annot /Subtype /Square /Rect [95 685 200 725] /IC [0 0 0] {keys} /AP << /N 7 0 R >> >>");
        let findings = audit_square(&annot, Some(translucent));
        assert!(findings.is_empty(), "{keys}: {findings:?}");
    }
    // The appearance paints opaque black whatever `/ca` claims.
    let opaque = ("0 g 0 0 105 40 re f\n", "");
    let findings =
        audit_square("<< /Type /Annot /Subtype /Square /Rect [95 685 200 725] /IC [0 0 0] /CA 0.3 /ca 0.3 /AP << /N 7 0 R >> >>", Some(opaque));
    assert_eq!(findings.len(), 1, "{findings:?}");
    // Opaque shapes the audit does not model as rectangles still hide the text: a cloudy border's
    // curved interior, an image, a shading. Translucent ones do not.
    let annot = "<< /Type /Annot /Subtype /Square /Rect [95 685 200 725] /IC [0 0 0] /ca 0.3 /AP << /N 7 0 R >> >>";
    for (content, resources) in [
        ("0 g 10 0 m 50 -5 90 5 100 20 c 90 35 50 45 10 40 c 0 20 l h f\n", ""),
        ("100 0 0 40 0 0 cm /Im Do\n", "/XObject << /Im 8 0 R >>"),
        ("/Sh0 sh\n", "/Shading << >>"),
    ] {
        let findings = audit_square(annot, Some((content, resources)));
        assert_eq!(findings.len(), 1, "{content}: {findings:?}");
        let translucent = format!("/GS0 gs {content}");
        let resources = format!("{resources} /ExtGState << /GS0 << /ca 0.3 >> >>");
        let findings = audit_square(annot, Some((&translucent, &resources)));
        assert!(findings.is_empty(), "translucent {content}: {findings:?}");
    }
    // No appearance: an opaque fill with a translucent border covers; a translucent fill does not.
    let findings = audit_square("<< /Type /Annot /Subtype /Square /Rect [95 685 200 725] /IC [0 0 0] /CA 0.5 /ca 1 >>", None);
    assert_eq!(findings.len(), 1, "{findings:?}");
    let findings = audit_square("<< /Type /Annot /Subtype /Square /Rect [95 685 200 725] /IC [0 0 0] /CA 1 /ca 0.5 >>", None);
    assert!(findings.is_empty(), "{findings:?}");
    let findings = audit_square("<< /Type /Annot /Subtype /Square /Rect [95 685 200 725] /IC [0 0 0] /CA 0.5 >>", None);
    assert!(findings.is_empty(), "{findings:?}");
}

/// `sc`/`scn` in an ICC-based, CIE-based or Separation space paints a dark cover after a light
/// fill; so does a space that is not read, which must not keep the light colour.
#[test]
fn array_colour_spaces_do_not_keep_a_stale_light_fill() {
    let spaces = [
        ("[/ICCBased 6 0 R]", "0 0 0 sc"),
        ("[/CalRGB << /WhitePoint [0.95 1 1.09] >>]", "0 0 0 sc"),
        ("[/CalGray << /WhitePoint [0.95 1 1.09] >>]", "0 sc"),
        ("[/Separation /Black /DeviceGray << /FunctionType 2 /Domain [0 1] /N 1 >>]", "1 scn"),
        ("[/Indexed [/ICCBased 6 0 R] 1 <FFFFFF000000>]", "1 sc"),
    ];
    for (space, set_dark) in spaces {
        for light in ["0.8 g", "/DeviceRGB cs .8 .8 .8 sc"] {
            let mut b = Builder::new();
            b.add("<< /Type /Catalog /Pages 2 0 R >>");
            b.add("<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
            b.add(&format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> /ColorSpace << /Cs1 {space} >> >> >>"));
            b.add_stream(format!("BT /F1 24 Tf 100 700 Td (SECRET) Tj ET\n{light}\n/Cs1 cs {set_dark}\n98 688 94 32 re f\n").as_bytes());
            b.add(FONT);
            b.add_stream_with(b"", "/N 3");
            let findings = audit_redactions(&open(b.build())).expect("audit must run");
            assert_eq!(findings.len(), 1, "{space} after {light}: {findings:?}");
        }
    }
}

/// A big Indexed lookup string in the page resources is not copied by every `cs` that names it.
#[test]
fn repeated_cs_over_a_large_lookup_stays_cheap() {
    let lookup = "00".repeat(2_000_000);
    let mut content = b"BT /F1 24 Tf 100 700 Td (SECRET) Tj ET\n".to_vec();
    for _ in 0..20_000 {
        content.extend_from_slice(b"/C cs\n");
    }
    content.extend_from_slice(b"98 688 94 32 re f\n");
    let mut b = Builder::new();
    b.add("<< /Type /Catalog /Pages 2 0 R >>");
    b.add("<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    b.add(&format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> /ColorSpace << /C [/Indexed /DeviceRGB 255 <{lookup}>] >> >> >>"));
    b.add_stream(&content);
    b.add(FONT);
    let start = std::time::Instant::now();
    let findings = audit_redactions(&open(b.build())).expect("audit must run");
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert!(start.elapsed() < std::time::Duration::from_secs(20), "{:?}", start.elapsed());
}

/// Copying a covered line's text walks all of it, padding included, so a long padded line under
/// many covers costs its bytes once per cover, not one run per cover (CodeRabbit).
#[test]
fn covered_text_bytes_count_against_the_comparison_bound() {
    // One run: 20 KiB of spaces around a word, which trims to the word alone.
    let mut content = b"BT /F1 24 Tf 100 700 Td (".to_vec();
    content.extend_from_slice(&[b' '; 10_000]);
    content.extend_from_slice(b"SECRET");
    content.extend_from_slice(&[b' '; 10_000]);
    content.extend_from_slice(b") Tj ET\n0 g\n");
    for _ in 0..10 {
        content.extend_from_slice(b"-1 688 1000000 32 re f\n");
    }
    let doc = open(one_page(&content, ""));
    let lines = pdfcraft_edit::glyph_text_lines(&doc, &pdfcraft_model::pages(&doc)[0]).expect("text");
    assert_eq!(lines.len(), 1);
    let bytes = lines[0].text.len();
    assert!(bytes > 20_000, "{bytes} bytes of text");
    // Each cover: one comparison for the line's box and one for its word, plus its bytes when it is hidden.
    let exact = crate::Limits { comparisons: 10 * (2 + bytes / crate::TEXT_BYTES_PER_COMPARISON), covered_text: usize::MAX };
    let findings = crate::audit(&doc, exact).expect("within the budget");
    assert_eq!(findings.len(), 10, "{findings:?}");
    assert!(findings.iter().all(|f| f.covered_text == "SECRET"), "{findings:?}");
    let short = crate::Limits { comparisons: exact.comparisons - 1, ..exact };
    assert!(matches!(crate::audit(&doc, short), Err(crate::AuditError::TooManyComparisons)));
}

/// One annotation list shared by many pages makes a finding on each: every finding's record
/// counts against the output bound, text or no text (CodeRabbit).
#[test]
fn every_finding_record_counts_against_the_output_bound() {
    let content = b"BT /F1 24 Tf 100 700 Td (SECRET) Tj ET\n";
    let mut b = Builder::new();
    b.add("<< /Type /Catalog /Pages 2 0 R >>");
    b.add("<< /Type /Pages /Kids [3 0 R 7 0 R 8 0 R] /Count 3 >>");
    b.add("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> /Annots 6 0 R >>");
    b.add_stream(content);
    b.add(FONT);
    b.add("[<< /Type /Annot /Subtype /Redact /Rect [95 685 200 725] >>]");
    b.add("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> /Annots 6 0 R >>");
    b.add("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> /Annots 6 0 R >>");
    let doc = open(b.build());
    let one = "SECRET".len() + std::mem::size_of::<AuditFinding>();
    let exact = crate::Limits { comparisons: usize::MAX, covered_text: 3 * one };
    assert_eq!(crate::audit(&doc, exact).expect("within the budget").len(), 3);
    let short = crate::Limits { covered_text: 3 * one - 1, ..exact };
    assert!(matches!(crate::audit(&doc, short), Err(crate::AuditError::PartialOutput { findings }) if findings.len() == 2));
}

#[test]
fn clipping_path_prunes_clipped_out_box() {
    // Negative control (#3118): box is drawn outside the active clip, so it hides nothing.
    let content = b"BT /F1 24 Tf 100 700 Td (SECRET DATA 123) Tj ET\nq 0 0 10 10 re W n 0 g 100 688 220 32 re f Q\n";
    let findings = audit_redactions(&open(one_page(content, ""))).expect("audit must run");
    assert!(findings.is_empty(), "{findings:?}");

    // Paired positive control: clipping path contains the box, so the cover is detected.
    let content = b"BT /F1 24 Tf 100 700 Td (SECRET DATA 123) Tj ET\nq 90 680 240 50 re W n 0 g 100 688 220 32 re f Q\n";
    let findings = audit_redactions(&open(one_page(content, ""))).expect("audit must run");
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(findings[0].kind, FindingKind::CoveredText);
    assert!(findings[0].covered_text.contains("SECRET"));

    // Disjoint clips leave an empty intersection so nothing visible is painted.
    let content = b"BT /F1 24 Tf 100 700 Td (SECRET DATA 123) Tj ET\nq 0 0 10 10 re W n 50 50 10 10 re W n 0 g 100 688 220 32 re f Q\n";
    let findings = audit_redactions(&open(one_page(content, ""))).expect("audit must run");
    assert!(findings.is_empty(), "disjoint clips leave nothing visible: {findings:?}");

    // A clip that is not an axis-aligned rectangle fails closed as unknown and keeps the candidate cover.
    let content = b"BT /F1 24 Tf 100 700 Td (SECRET DATA 123) Tj ET\nq 0 0 m 612 0 l 306 792 l h W n 0 g 100 688 220 32 re f Q\n";
    let findings = audit_redactions(&open(one_page(content, ""))).expect("audit must run");
    assert_eq!(findings.len(), 1, "non-rectangular clip path fails closed: {findings:?}");
    assert!(findings[0].covered_text.contains("SECRET"));
}

#[test]
fn form_bbox_clips_contained_drawing() {
    // Negative control (#3118): form BBox does not reach the text.
    let mut b = Builder::new();
    b.add("<< /Type /Catalog /Pages 2 0 R >>");
    b.add("<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    b.add("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 6 0 R >> /XObject << /Fm 5 0 R >> >> >>");
    b.add_stream(b"BT /F1 24 Tf 100 700 Td (SECRET DATA 123) Tj ET\n/Fm Do\n");
    b.add_stream_with(b"0 g\n100 688 220 32 re f\n", "/Type /XObject /Subtype /Form /BBox [0 0 10 10]");
    b.add(FONT);
    let findings = audit_redactions(&open(b.build())).expect("audit must run");
    assert!(findings.is_empty(), "{findings:?}");

    // Paired positive control: form BBox covers the text.
    let mut b = Builder::new();
    b.add("<< /Type /Catalog /Pages 2 0 R >>");
    b.add("<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    b.add("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 6 0 R >> /XObject << /Fm 5 0 R >> >> >>");
    b.add_stream(b"BT /F1 24 Tf 100 700 Td (SECRET DATA 123) Tj ET\n/Fm Do\n");
    b.add_stream_with(b"0 g\n100 688 220 32 re f\n", "/Type /XObject /Subtype /Form /BBox [0 0 612 792]");
    b.add(FONT);
    let findings = audit_redactions(&open(b.build())).expect("audit must run");
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert!(findings[0].covered_text.contains("SECRET"));
}

#[test]
fn optional_content_hidden_layer_is_not_reported() {
    // Negative control (#3118): box is drawn inside a layer that is default OFF.
    let mut b = Builder::new();
    b.add("<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [6 0 R] /D << /OFF [6 0 R] >> >> >>");
    b.add("<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    b.add(
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> /Properties << /L1 6 0 R >> >> >>",
    );
    b.add_stream(b"BT /F1 24 Tf 100 700 Td (SECRET DATA 123) Tj ET\n/OC /L1 BDC\n0 g\n100 688 220 32 re f\nEMC\n");
    b.add(FONT);
    b.add("<< /Type /OCG /Name (Hidden) >>");
    let findings = audit_redactions(&open(b.build())).expect("audit must run");
    assert!(findings.is_empty(), "{findings:?}");

    // Paired positive control: box is drawn inside a layer that is visible.
    let mut b = Builder::new();
    b.add("<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [6 0 R] /D << /Order [6 0 R] >> >> >>");
    b.add("<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    b.add(
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> /Properties << /L1 6 0 R >> >> >>",
    );
    b.add_stream(b"BT /F1 24 Tf 100 700 Td (SECRET DATA 123) Tj ET\n/OC /L1 BDC\n0 g\n100 688 220 32 re f\nEMC\n");
    b.add(FONT);
    b.add("<< /Type /OCG /Name (Visible) >>");
    let findings = audit_redactions(&open(b.build())).expect("audit must run");
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert!(findings[0].covered_text.contains("SECRET"));
}

#[test]
fn text_clipping_mode_fill_is_not_reported_as_cover() {
    // Negative control (#3118): fill through Tr 7 text clip fills the glyphs, not a page cover.
    let content = b"q BT /F1 24 Tf 7 Tr 100 700 Td (SECRET DATA 123) Tj ET 0 0 0.5 rg 0 0 612 792 re f Q\n";
    let findings = audit_redactions(&open(one_page(content, ""))).expect("audit must run");
    assert!(findings.is_empty(), "{findings:?}");

    // Paired positive control: after Q restores normal clipping (or with 0 Tr), fill is detected.
    let content = b"q BT /F1 24 Tf 7 Tr 100 700 Td (SECRET DATA 123) Tj ET Q 0 g 100 688 220 32 re f\n";
    let findings = audit_redactions(&open(one_page(content, ""))).expect("audit must run");
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert!(findings[0].covered_text.contains("SECRET"));

    // 4 Tr clips like 7 Tr: text clipping modes 4..=7 fill glyphs, not a page cover.
    let content = b"q BT /F1 24 Tf 4 Tr 100 700 Td (SECRET DATA 123) Tj ET 0 g 0 0 612 792 re f Q\n";
    let findings = audit_redactions(&open(one_page(content, ""))).expect("audit must run");
    assert!(findings.is_empty(), "Tr 4 text clip fills glyphs: {findings:?}");

    // 3 Tr (neither stroke nor fill) does not clip: a black box over invisible, extractable text is still a cover.
    let content = b"BT /F1 24 Tf 3 Tr 100 700 Td (SECRET DATA 123) Tj ET\n0 g 100 688 220 32 re f\n";
    let findings = audit_redactions(&open(one_page(content, ""))).expect("audit must run");
    assert_eq!(findings.len(), 1, "Tr 3 text does not clip: {findings:?}");
    assert!(findings[0].covered_text.contains("SECRET"));
}

#[test]
fn white_cover_distinguishes_painted_and_clip_only_glyph_sources() {
    let doc = open(one_page(b"BT /F1 24 Tf 100 700 Td (Sample) Tj ET", ""));
    let lines = pdfcraft_edit::glyph_text_lines(&doc, &pdfcraft_model::pages(&doc)[0]).expect("text");
    let line = &lines[0];
    let mut cover = crate::cover::FilledRect {
        image: None,
        rect: line.rect,
        rgb: [1.0; 3],
        pos: (0, 10),
        glyph_source: Some(crate::cover::GlyphSource { operators: 0..5, painted: false }),
    };

    assert!(!crate::hides(&cover, line));
    cover.glyph_source.as_mut().unwrap().painted = true;
    assert!(crate::hides(&cover, line));
}

#[test]
fn glyph_clipping_keeps_covers_over_independent_text() {
    let content = b"BT /F1 24 Tf 100 700 Td (SECRET DATA 123) Tj ET q BT /F1 24 Tf 7 Tr 100 700 Td (MASK) Tj ET 0 g 100 688 220 32 re f Q";
    let findings = audit_redactions(&open(one_page(content, ""))).expect("audit must run");
    assert!(findings.iter().any(|finding| finding.covered_text.contains("SECRET")), "{findings:?}");
}

#[test]
fn empty_glyph_shows_leave_clipping_unchanged() {
    let blank = r#"BT /F1 24 Tf 7 Tr () Tj [() 120 ()] TJ () ' 0 0 () " /F1 0 Tf (TEXT) Tj ET"#;
    let fill = "0 g 100 688 220 32 re f";
    let content = format!("BT /F1 24 Tf 100 700 Td (SECRET DATA 123) Tj ET {blank} {fill}");
    let findings = audit_redactions(&open(one_page(content.as_bytes(), ""))).expect("audit must run");
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert!(findings[0].covered_text.contains("SECRET"));

    let content = format!("BT /F1 24 Tf 7 Tr 100 700 Td (MASK) Tj ET {blank} {fill}");
    let findings = audit_redactions(&open(one_page(content.as_bytes(), ""))).expect("audit must run");
    assert!(findings.is_empty(), "a blank show must preserve the previous text clip: {findings:?}");
}

#[test]
fn unclosed_oc_in_form_xobject_does_not_leak_to_parent() {
    let mut b = Builder::new();
    b.add("<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [6 0 R] /D << /OFF [6 0 R] >> >> >>");
    b.add("<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    b.add(
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> /XObject << /Fm 7 0 R >> /Properties << /L1 6 0 R >> >> >>",
    );
    // Page: text, then /Fm Do (which has unclosed /OC /L1 BDC), then genuine cover over text.
    b.add_stream(b"BT /F1 24 Tf 100 700 Td (SECRET DATA 123) Tj ET\n/Fm Do\n0 g\n100 688 220 32 re f\n");
    b.add(FONT);
    b.add("<< /Type /OCG /Name (Hidden) >>");
    // Form Fm leaves /OC /L1 unclosed (no EMC)
    b.add_stream_with(
        b"/OC /L1 BDC\n0 g\n0 0 10 10 re f\n",
        "/Type /XObject /Subtype /Form /BBox [0 0 10 10] /Resources << /Properties << /L1 6 0 R >> >>",
    );
    let findings = audit_redactions(&open(b.build())).expect("audit must run");
    assert_eq!(findings.len(), 1, "genuine cover following unclosed form OC must not be suppressed: {findings:?}");
    assert!(findings[0].covered_text.contains("SECRET"));
}

#[test]
fn rotated_re_cover_detection() {
    // 90-degree axis-aligned rotation: (x_user, y_user) = (800 - y, x)
    // with rect [688, 480, 32, 220] mapping to user space [100, 688, 320, 720] over the text.
    let content = b"BT /F1 24 Tf 100 700 Td (SECRET DATA 123) Tj ET\nq 0 1 -1 0 800 0 cm 0 g 688 480 32 220 re f Q\n";
    let findings = audit_redactions(&open(one_page(content, ""))).expect("audit must run");
    assert_eq!(findings.len(), 1, "90-deg rotated axis-aligned rect is detected: {findings:?}");
    assert!(findings[0].covered_text.contains("SECRET"));

    // 45-degree rotation: keep the conservative bounding-box result.
    let content = b"BT /F1 24 Tf 100 700 Td (SECRET DATA 123) Tj ET\nq 0.7071 0.7071 -0.7071 0.7071 200 550 cm 0 g 10 10 160 160 re f Q\n";
    let findings = audit_redactions(&open(one_page(content, ""))).expect("audit must run");
    assert_eq!(findings.len(), 1, "the rotated cover must still be reported: {findings:?}");
}

#[test]
fn nested_marked_content_inside_hidden_oc_is_not_reported() {
    let mut b = Builder::new();
    b.add("<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [6 0 R] /D << /OFF [6 0 R] >> >> >>");
    b.add("<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    b.add(
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> /Properties << /L1 6 0 R >> >> >>",
    );
    // Nested marked content (/Span) inside hidden layer (/OC /L1): box remains on hidden layer after inner EMC.
    b.add_stream(b"BT /F1 24 Tf 100 700 Td (SECRET DATA 123) Tj ET\n/OC /L1 BDC\n/Span << >> BDC\nEMC\n0 g\n100 688 220 32 re f\nEMC\n");
    b.add(FONT);
    b.add("<< /Type /OCG /Name (Hidden) >>");
    let findings = audit_redactions(&open(b.build())).expect("audit must run");
    assert!(findings.is_empty(), "box inside nested marked content on hidden OC layer must not be reported: {findings:?}");
}

const IMAGE_TEXT: &[u8] = b"BT /F1 24 Tf 72 700 Td (Hello secret world) Tj ET\n";
const IMAGE_DRAW: &[u8] = b"q 72 0 0 28 130 692 cm /Im Do Q\n";

/// Build a synthetic Letter page with text, an image XObject, reusable graphics states and
/// optional extra streams for forms or soft masks, using stable object numbers.
fn image_page(content: &[u8], image: &[u8], image_dict: &str, extras: &[(&[u8], &str)]) -> Vec<u8> {
    let mut b = Builder::new();
    b.add("<< /Type /Catalog /Pages 2 0 R >>");
    b.add("<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    b.add("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> /XObject << /Im 6 0 R /Fm 7 0 R >> /ExtGState << /Half << /ca 0.5 >> /Empty << /ca 0 >> /Other << /CA 0.5 >> /Soft << /SMask << /S /Alpha >> >> /Normal << /SMask /None /BM /Normal >> /Screen << /BM /Screen >> /Over << /op true >> /NoOver << /op false >> >> >> >>");
    b.add_stream(content);
    b.add(FONT);
    b.add_stream_with(image, &format!("/Type /XObject /Subtype /Image {image_dict}"));
    for &(data, dict) in extras {
        b.add_stream_with(data, dict);
    }
    b.build()
}
/// Build an image-audit page whose image is one 8-bit DeviceGray sample.
fn gray_image(content: &[u8], sample: u8) -> Vec<u8> {
    image_page(content, &[sample], "/Width 1 /Height 1 /BitsPerComponent 8 /ColorSpace /DeviceGray", &[])
}
/// Concatenate content fragments without inserting separators; callers supply token boundaries.
fn joined(parts: &[&[u8]]) -> Vec<u8> {
    parts.concat()
}

/// Image XObjects, stencil masks and inline images from #3117 are reported as covers while
/// the hidden text remains extractable, with the expected user-space cover rectangle.
#[test]
fn image_covers_from_issue_3117_are_found() {
    let content = joined(&[IMAGE_TEXT, IMAGE_DRAW]);
    for bytes in [
        gray_image(&content, 0),
        image_page(&content, &[0], "/Width 1 /Height 1 /ImageMask true /BitsPerComponent 1", &[]),
        one_page(&joined(&[IMAGE_TEXT, b"q 72 0 0 28 130 692 cm BI /W 1 /H 1 /CS /G /BPC 8 ID \x00 EI Q"]), ""),
    ] {
        let doc = open(bytes);
        assert!(pdfcraft_edit::text_lines(&doc, 0).unwrap().iter().any(|l| l.text.contains("secret")));
        let f = audit_redactions(&doc).unwrap();
        assert_eq!(f.len(), 1, "{f:?}");
        assert!(f[0].covered_text.contains("secret"));
        assert_eq!(f[0].rect, [130.0, 692.0, 202.0, 720.0]);
    }
}
/// Images behind text, high-contrast white samples and unpainted stencil bits are not covers.
#[test]
fn image_backgrounds_white_samples_and_empty_stencils_are_not_covers() {
    let content = joined(&[IMAGE_TEXT, IMAGE_DRAW]);
    for bytes in [
        gray_image(&joined(&[IMAGE_DRAW, IMAGE_TEXT]), 0),
        gray_image(&content, 255),
        gray_image(&joined(&[IMAGE_TEXT, b"1 g ", IMAGE_DRAW]), 255),
        image_page(&content, &[255], "/Width 1 /Height 1 /ImageMask true /BitsPerComponent 1", &[]),
    ] {
        assert!(audit_redactions(&open(bytes)).unwrap().is_empty());
    }
}
/// Stencil Decode polarity selects painted bits and the current fill determines contrast;
/// ordinary image samples retain their own colour regardless of the current fill.
#[test]
fn image_stencil_decode_and_fill_are_respected() {
    let content = joined(&[IMAGE_TEXT, IMAGE_DRAW]);
    for (sample, decode, expected) in [(0, "[0 1]", 1), (255, "[0 1]", 0), (0, "[1 0]", 0), (255, "[1 0]", 1)] {
        let bytes = image_page(&content, &[sample], &format!("/Width 1 /Height 1 /ImageMask true /BitsPerComponent 1 /Decode {decode}"), &[]);
        assert_eq!(audit_redactions(&open(bytes)).unwrap().len(), expected);
    }
    let content = joined(&[IMAGE_TEXT, b"1 g\n", IMAGE_DRAW]);
    let bytes = image_page(&content, &[0], "/Width 1 /Height 1 /ImageMask true /BitsPerComponent 1", &[]);
    assert!(audit_redactions(&open(bytes)).unwrap().is_empty());
    // Ordinary images ignore the current nonstroking colour.
    assert_eq!(audit_redactions(&open(gray_image(&content, 0))).unwrap().len(), 1);
}
/// Reflection, rotation, composed transforms and shear use actual image polygons, so a thin
/// diagonal whose bounding box overlaps text does not become a false cover.
#[test]
fn image_ctm_and_exact_rotated_geometry_are_respected() {
    for draw in
        [b"q -72 0 0 28 202 692 cm /Im Do Q".as_slice(), b"q 0 28 -72 0 202 692 cm /Im Do Q", b"q 1 0 0 1 130 692 cm 72 0 0 28 0 0 cm /Im Do Q"]
    {
        assert_eq!(audit_redactions(&open(gray_image(&joined(&[IMAGE_TEXT, draw]), 0))).unwrap().len(), 1);
    }
    // A thin diagonal's bounding box covers the word, its actual painted area does not.
    let draw = b"q 72 28 -0.1 0.1 130 692 cm /Im Do Q";
    assert!(audit_redactions(&open(gray_image(&joined(&[IMAGE_TEXT, draw]), 0))).unwrap().is_empty());
    // A sheared image that really covers the word is still detected.
    let draw = b"q 100 0 10 40 120 685 cm /Im Do Q";
    assert_eq!(audit_redactions(&open(gray_image(&joined(&[IMAGE_TEXT, draw]), 0))).unwrap().len(), 1);
}
/// Image detection intersects active and nested clips and restores them with `Q`, retaining
/// real overlaps and discarding clipped-out or insufficient painted coverage.
#[test]
fn image_clips_apply_only_to_images_and_restore_with_q() {
    for clip in [b"0 0 10 10 re W n\n".as_slice(), b"130 692 1 28 re W* n\n", b"0 0 10 10 re W n 100 100 10 10 re W n\n"] {
        let content = joined(&[IMAGE_TEXT, b"q ", clip, IMAGE_DRAW, b" Q"]);
        assert!(audit_redactions(&open(gray_image(&content, 0))).unwrap().is_empty());
    }
    let content = joined(&[IMAGE_TEXT, b"q 0 0 10 10 re W n Q\n", IMAGE_DRAW]);
    assert_eq!(audit_redactions(&open(gray_image(&content, 0))).unwrap().len(), 1);
    let content = joined(&[IMAGE_TEXT, b"q 130 692 72 28 re W n\n", IMAGE_DRAW, b"Q"]);
    assert_eq!(audit_redactions(&open(gray_image(&content, 0))).unwrap().len(), 1);
}
/// Nonstroking alpha survives ExtGStates that omit it and is restored by `Q`; transparent
/// and translucent images follow the existing policy of not counting as opaque covers.
#[test]
fn image_alpha_retains_unspecified_extgstate_entries() {
    for prefix in [b"/Half gs ".as_slice(), b"/Empty gs ", b"/Half gs /Other gs "] {
        assert!(audit_redactions(&open(gray_image(&joined(&[IMAGE_TEXT, prefix, IMAGE_DRAW]), 0))).unwrap().is_empty());
    }
    let content = joined(&[IMAGE_TEXT, b"q /Half gs Q ", IMAGE_DRAW]);
    assert_eq!(audit_redactions(&open(gray_image(&content, 0))).unwrap().len(), 1);
}
/// Images reached through forms obey the form BBox and matrix and can cover earlier page text.
#[test]
fn image_form_matrix_bbox_and_paint_order() {
    let draw = b"q 72 0 0 28 130 692 cm /Im Do Q";
    for (bbox, expected) in [("[0 0 0 0]", 0), ("[0 0 10 10]", 0), ("[130 692 202 720]", 1)] {
        // Forms must have their own resources; Im references the page's image object.
        let form = format!("/Subtype /Form /BBox {bbox} /Resources << /XObject << /Im 6 0 R >> >>");
        let content = joined(&[IMAGE_TEXT, b"/Fm Do"]);
        let bytes = image_page(&content, &[0], "/Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8", &[(draw, &form)]);
        assert_eq!(audit_redactions(&open(bytes)).unwrap().len(), expected);
    }
    let form = "/Subtype /Form /BBox [0 0 1 1] /Matrix [72 0 0 28 130 692] /Resources << /XObject << /Im 6 0 R >> >>";
    let bytes =
        image_page(&joined(&[IMAGE_TEXT, b"/Fm Do"]), &[0], "/Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8", &[(b"/Im Do", form)]);
    assert_eq!(audit_redactions(&open(bytes)).unwrap().len(), 1);
}
/// Sample rows run top to bottom, and only fully opaque soft-mask samples contribute area;
/// coverage of the upper and lower halves is measured against the word's actual position.
#[test]
fn image_sample_rows_and_partial_soft_masks() {
    let content = joined(&[IMAGE_TEXT, IMAGE_DRAW]);
    let image = "/Width 1 /Height 2 /ColorSpace /DeviceGray /BitsPerComponent 8 /SMask 7 0 R";
    let mask = "/Subtype /Image /Width 1 /Height 2 /ColorSpace /DeviceGray /BitsPerComponent 8";
    for (alpha, expected) in [([255, 255], 1), ([0, 0], 0), ([128, 128], 0), ([0, 255], 0)] {
        let bytes = image_page(&content, &[0, 0], image, &[(&alpha, mask)]);
        assert_eq!(audit_redactions(&open(bytes)).unwrap().len(), expected);
    }
    // Top half is black. It covers enough of the word; the bottom half alone does not.
    for (data, expected) in [([0, 255], 1), ([255, 0], 0)] {
        let bytes = image_page(&content, &data, "/Width 1 /Height 2 /ColorSpace /DeviceGray /BitsPerComponent 8", &[]);
        assert_eq!(audit_redactions(&open(bytes)).unwrap().len(), expected);
    }
}
/// Unsupported formats, excessive or truncated samples, complex clips, transparency and
/// optional content fail the audit instead of producing an incomplete clean result.
#[test]
fn image_incomplete_analysis_is_an_error() {
    let content = joined(&[IMAGE_TEXT, IMAGE_DRAW]);
    for dict in [
        "/Width 1 /Height 1 /ColorSpace /CalGray /BitsPerComponent 8",
        "/Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /DCTDecode",
        "/Width 1000001 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8",
        "/Width 2 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8",
        "/Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 /Interpolate true",
        "/Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 /Mask [0 0]",
    ] {
        assert!(audit_redactions(&open(image_page(&content, &[0], dict, &[]))).is_err(), "{dict}");
    }
    for prefix in [b"0 0 m 10 10 l W n ".as_slice(), b"/Soft gs ", b"/OC /Hidden BDC "] {
        assert!(audit_redactions(&open(gray_image(&joined(&[IMAGE_TEXT, prefix, IMAGE_DRAW]), 0))).is_err());
    }
    let bytes = one_page(b"BI /W 1 /H 1 /BPC 8 /CS /G ID truncated", "");
    assert!(audit_redactions(&open(bytes)).is_err());
}

/// Inline abbreviations and lossless filters decode correctly alongside packed samples,
/// inverted Decode arrays and supported DeviceRGB/DeviceCMYK image colours.
#[test]
fn image_inline_filters_decode_and_packed_samples() {
    for image in [b"BI /W 1 /H 1 /CS /G /BPC 8 /F /AHx ID 00> EI".as_slice(), b"BI /W 1 /H 1 /IM true /BPC 1 /D [1 0] ID \xff EI"] {
        let content = joined(&[IMAGE_TEXT, b"q 72 0 0 28 130 692 cm ", image, b" Q"]);
        assert_eq!(audit_redactions(&open(one_page(&content, ""))).unwrap().len(), 1);
    }
    let content = joined(&[IMAGE_TEXT, IMAGE_DRAW]);
    for (data, dict) in [
        (&[0, 0, 0][..], "/Width 1 /Height 1 /ColorSpace /DeviceRGB /BitsPerComponent 8"),
        (&[0, 0, 0, 255][..], "/Width 1 /Height 1 /ColorSpace /DeviceCMYK /BitsPerComponent 8"),
        (&[0][..], "/Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 1"),
        (&[255][..], "/Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 /Decode [1 0]"),
    ] {
        assert_eq!(audit_redactions(&open(image_page(&content, data, dict, &[]))).unwrap().len(), 1);
    }
}
/// Image comparisons and stored coverage vertices consume bounded work and error on excess.
#[test]
fn image_comparisons_and_coverage_are_bounded() {
    let content = joined(&[IMAGE_TEXT, IMAGE_DRAW]);
    let doc = open(gray_image(&content, 0));
    let limits = crate::Limits { comparisons: 1, covered_text: usize::MAX };
    assert!(matches!(crate::audit(&doc, limits), Err(crate::AuditError::TooManyComparisons)));
    let doc = open(image_page(&content, &vec![0; 100_001], "/Width 1 /Height 100001 /BitsPerComponent 8 /ColorSpace /DeviceGray", &[]));
    assert!(audit_redactions(&doc).is_err());
}
#[test]
fn image_comparison_limit_keeps_earlier_findings() {
    // Use ordinary page content and small internal allowances to exercise both comparison charges.
    let content = joined(&[IMAGE_TEXT, b"0 g 70 690 250 35 re f\n", IMAGE_DRAW, b"\n1 g 70 690 250 35 re f"]);
    let doc = open(gray_image(&content, 0));
    let pages = pdfcraft_model::pages(&doc);
    let lines = pdfcraft_edit::glyph_text_lines(&doc, &pages[0]).expect("read text");
    assert_eq!(lines.len(), 1);
    let words = lines[0].ink.len().max(lines[0].runs().count()).max(1);
    let text_cost = lines[0].text.len() / crate::TEXT_BYTES_PER_COMPARISON;
    let (covers, _) = crate::cover::filled_rects(&doc, &pages[0].dict, &Default::default(), pages[0].crop(&doc)).expect("walk page");
    assert!(covers[0].image.is_none());
    let image_cost = covers[1].image.as_ref().expect("image cover").cost() * words * 4;
    // Nearby-line filtering now charges one box check on this one-line page too.
    let path_cost = 1 + words + text_cost;
    for comparisons in [path_cost, path_cost + image_cost, path_cost + image_cost + words] {
        let limits = crate::Limits { comparisons, covered_text: usize::MAX };
        let result = crate::audit(&doc, limits);
        assert!(
            matches!(&result, Err(crate::AuditError::PartialImages { reason, findings })
                if reason.contains("covers and text lines") && findings.len() == 1
                    && findings[0].kind == FindingKind::CoveredText),
            "{comparisons}: {result:#?}"
        );
    }
    // With only enough allowance to finish the image, the later path check fails
    // closed and still returns both findings from the completed checks.
    let limits = crate::Limits { comparisons: 2 * path_cost + image_cost, covered_text: usize::MAX };
    let result = crate::audit(&doc, limits);
    let complete = audit_redactions(&doc).unwrap();
    assert_eq!(complete.len(), 3);
    assert!(
        matches!(&result, Err(crate::AuditError::PartialImages { findings, .. })
            if findings.len() == 2 && findings.iter().zip(&complete).all(|(a, b)| a.kind == b.kind && a.rect == b.rect)),
        "{result:#?}"
    );
}

#[test]
fn view_work_limit_keeps_established_findings() {
    let extra = "null ".repeat(4097);
    let applications =
        [extra.clone(), format!("<< /Event /View /Category [/View {extra}] >>"), format!("<< /Event /View /Category [/View] /OCGs [{extra}] >>")];
    for entries in applications {
        let mut b = Builder::new();
        b.add(&format!("<< /Type /Catalog /Pages 2 0 R /OCProperties << /D << /AS [{entries}] >> >> >>"));
        b.add("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 612 792] >>");
        b.add("<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>");
        b.add_stream(&joined(&[IMAGE_TEXT, b"0 g 70 690 250 35 re f"]));
        b.add(FONT);
        let result = audit_redactions(&open(b.build()));
        assert!(
            matches!(&result, Err(crate::AuditError::PartialImages { reason, findings })
                if reason.contains("View analysis") && findings.len() == 1
                    && findings[0].kind == FindingKind::CoveredText),
            "{result:#?}"
        );
    }
}

/// Compound clipping paths fail as unsupported, while simple convex polygon clips are
/// evaluated exactly for both included and excluded image coverage.
#[test]
fn image_compound_clipping_requires_complete_analysis() {
    let content = joined(&[IMAGE_TEXT, b"0 0 10 10 re 130 692 72 28 re W n ", IMAGE_DRAW]);
    assert!(audit_redactions(&open(gray_image(&content, 0))).is_err());
    for (path, expected) in [(b"0 0 m 10 0 l 10 10 l 0 10 l h W n ".as_slice(), 0), (b"130 692 m 202 692 l 202 720 l 130 720 l h W n ", 1)] {
        assert_eq!(audit_redactions(&open(gray_image(&joined(&[IMAGE_TEXT, path, IMAGE_DRAW]), 0))).unwrap().len(), expected);
    }
}

#[test]
fn malformed_clip_sequences_leave_image_analysis_incomplete() {
    let bad_paths = [b"0 0 10 10 re W \n".as_slice(), b"0 0 m 10 0 l 10 10 l W 130 692 l n \n"];
    for path in bad_paths {
        let doc = open(gray_image(&joined(&[IMAGE_TEXT, path, IMAGE_DRAW, b" n"]), 0));
        assert!(matches!(audit_redactions(&doc), Err(crate::AuditError::Image(_))));
    }
}

/// Joined text lines retain each run's paint order: images cover earlier overlapped glyphs,
/// and do not hide text painted after the image merely because its line starts earlier.
#[test]
fn image_paint_order_is_checked_per_run_of_a_joined_line() {
    // Geometry joins these separate text-showing operators into one line. The image precedes
    // every glyph it overlaps, even though it follows the line's first operator.
    let content = joined(&[b"BT /F1 24 Tf 72 700 Td (Hello ) Tj ET\n", IMAGE_DRAW, b"BT /F1 24 Tf 133.344 700 Td (secret world) Tj ET"]);
    assert!(audit_redactions(&open(gray_image(&content, 0))).unwrap().is_empty());
    let wide_image = b"q 180 0 0 28 130 692 cm /Im Do Q\n";
    let content = joined(&[b"BT /F1 24 Tf 72 700 Td (Hello secret ) Tj ET\n", wide_image, b"BT /F1 24 Tf 205.368 700 Td (world) Tj ET"]);
    let findings = audit_redactions(&open(gray_image(&content, 0))).unwrap();
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0].covered_text, "Hello secret");
}

/// A page combining images with text inside forms errors because that text is not fully audited.
#[test]
fn image_with_unaudited_form_text_is_incomplete() {
    let content = b"/Fm Do\n";
    let form = "/Subtype /Form /BBox [0 0 612 792] /Resources << /Font << /F1 5 0 R >> /XObject << /Im 6 0 R >> >>";
    let bytes =
        image_page(content, &[0], "/Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8", &[(&joined(&[IMAGE_TEXT, IMAGE_DRAW]), form)]);
    assert!(audit_redactions(&open(bytes)).is_err());
}
/// Optional-content scope follows marked-content boundaries, independently of graphics-state
/// save/restore; an image inside it requires further analysis, even after `Q`.
#[test]
fn image_optional_content_state_does_not_follow_q_and_q_restore() {
    let content = joined(&[IMAGE_TEXT, b"q /OC /L1 BDC Q ", IMAGE_DRAW, b"EMC"]);
    assert!(audit_redactions(&open(gray_image(&content, 0))).is_err());
    let content = joined(&[IMAGE_TEXT, b"/OC /L1 BDC EMC ", IMAGE_DRAW]);
    assert_eq!(audit_redactions(&open(gray_image(&content, 0))).unwrap().len(), 1);
}
/// Overflowing or out-of-range transforms fail image analysis before geometry can be trusted.
#[test]
fn image_extreme_geometry_is_incomplete() {
    for draw in [b"q 1e300 0 0 28 130 692 cm /Im Do Q".as_slice(), b"q 1000000000000 0 0 28 130 692 cm /Im Do Q"] {
        assert!(audit_redactions(&open(gray_image(&joined(&[IMAGE_TEXT, draw]), 0))).is_err());
    }
}

/// Excessive graphics-state saves return an incomplete-audit error rather than grow unbounded.
#[test]
fn image_graphics_state_stack_is_bounded() {
    let content = joined(&[IMAGE_TEXT, &b"q ".repeat(4097), IMAGE_DRAW]);
    assert!(audit_redactions(&open(gray_image(&content, 0))).is_err());
}

/// Disconnected dark samples and stencil bits contribute their combined painted area,
/// excluding light samples and holes rather than treating the image bounds as opaque.
#[test]
fn image_sparse_samples_are_measured_as_a_union() {
    let content = joined(&[IMAGE_TEXT, IMAGE_DRAW]);
    for (data, expected) in [([0, 255, 0], 1), ([0, 255, 255], 0), ([255, 255, 255], 0)] {
        let bytes = image_page(&content, &data, "/Width 3 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8", &[]);
        assert_eq!(audit_redactions(&open(bytes)).unwrap().len(), expected);
    }
    let bytes = image_page(&content, &[0b01000000], "/Width 3 /Height 1 /ImageMask true /BitsPerComponent 1", &[]);
    assert_eq!(audit_redactions(&open(bytes)).unwrap().len(), 1);
}
/// Split content streams share transforms and paint order for inline images, detecting
/// images after text while leaving images painted before it unflagged.
#[test]
fn image_state_and_order_carry_across_content_streams() {
    let first = joined(&[IMAGE_TEXT, b"q 72 0 0 28 130 692 cm\n"]);
    let second = b"BI /W 1 /H 1 /CS /G /BPC 8 ID \x00 EI Q";
    assert_eq!(audit_redactions(&open(two_streams(&first, second))).unwrap().len(), 1);
    let before = joined(&[b"q 72 0 0 28 130 692 cm\n", second]);
    assert!(audit_redactions(&open(two_streams(&before, IMAGE_TEXT))).unwrap().is_empty());
}

#[test]
fn null_and_undefined_content_entries_keep_image_paint_order() {
    let entries = "null 99 0 R 4 1 R";
    let cover = b"q 72 0 0 28 130 692 cm BI /W 1 /H 1 /CS /G /BPC 8 ID \x00 EI Q";
    let doc = open(two_streams_with_entries(IMAGE_TEXT, entries, cover));
    assert_eq!(audit_redactions(&doc).unwrap().len(), 1);
    let doc = open(two_streams_with_entries(cover, entries, IMAGE_TEXT));
    assert!(audit_redactions(&doc).unwrap().is_empty());
}

#[test]
fn unreadable_indexed_content_entry_fails_the_audit() {
    let mut b = Builder::new();
    b.add("<< /Type /Catalog /Pages 2 0 R >>");
    b.add("<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    b.add("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R >>");
    b.add("<< /Length ) >>");
    let doc = open(b.build());
    assert!(doc.try_get(4).is_err());
    assert!(matches!(audit_redactions(&doc), Err(crate::AuditError::Cos(_))));
}

/// Unsupported blend, soft-mask and overprint states fail closed; explicit resets to normal
/// opaque compositing restore the ability to report an image cover.
#[test]
fn image_compositing_requires_opaque_normal_paint() {
    for prefix in [b"/Screen gs ".as_slice(), b"/Over gs "] {
        assert!(audit_redactions(&open(gray_image(&joined(&[IMAGE_TEXT, prefix, IMAGE_DRAW]), 0))).is_err());
    }
    for prefix in [b"/Screen gs /Normal gs ".as_slice(), b"/Soft gs /Normal gs ", b"/Over gs /NoOver gs "] {
        assert_eq!(audit_redactions(&open(gray_image(&joined(&[IMAGE_TEXT, prefix, IMAGE_DRAW]), 0))).unwrap().len(), 1);
    }
}

/// Synthetic image streams exercise decoder failures independently of the page's path covers.
#[test]
fn image_decode_failures_keep_findings() {
    let path = b"0 g 70 690 250 35 re f\n";
    let xobject = joined(&[IMAGE_TEXT, path, IMAGE_DRAW]);
    let inline = joined(&[IMAGE_TEXT, path, b"q 72 0 0 28 130 692 cm BI /W 1 /H 1 /CS /G /BPC 8 /F [/AHx /DCT] ID 00> EI Q"]);
    const GRAY: &str = "/Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8";
    let cases = [
        ("image", image_page(&xobject, &[0], &format!("{GRAY} /Filter /DCTDecode"), &[])),
        ("soft mask", image_page(&xobject, &[0], &format!("{GRAY} /SMask 7 0 R"), &[(&[0], &format!("{GRAY} /Filter /DCTDecode"))])),
        ("inline", one_page(&inline, "")),
    ];
    let results = cases.map(|(kind, bytes)| (kind, audit_redactions(&open(bytes))));
    assert!(
        results.iter().all(|(_, result)| matches!(result, Err(crate::AuditError::PartialImages { reason, findings })
        if reason.contains("DCTDecode") && findings.len() == 1 && findings[0].covered_text == "Hello secret world")),
        "{results:#?}"
    );
}

#[test]
fn invalid_later_page_content_keeps_earlier_findings() {
    let mut b = Builder::new();
    b.add("<< /Type /Catalog /Pages 2 0 R >>");
    b.add("<< /Type /Pages /Kids [3 0 R 6 0 R] /Count 2 /MediaBox [0 0 612 792] >>");
    b.add("<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>");
    b.add_stream(&joined(&[IMAGE_TEXT, b"0 g 70 690 250 35 re f"]));
    b.add(FONT);
    b.add("<< /Type /Page /Parent 2 0 R /Contents [42] >>");
    let result = audit_redactions(&open(b.build()));
    assert!(
        matches!(&result, Err(crate::AuditError::PartialImages { reason, findings })
        if reason.contains("unreadable page content entry") && findings.len() == 1 && findings[0].page == 0
            && findings[0].covered_text == "Hello secret world"),
        "{result:#?}"
    );
}

#[test]
fn cs_resets_initial_fill_handles_unreadable_lookup_and_caps_indexed_table() {
    // 1. Selecting a Device space via `cs` resets fill colour to black even without `sc`/`scn`.
    for cs_op in ["/DeviceGray cs", "/DeviceRGB cs", "/DeviceCMYK cs"] {
        let content = format!("BT /F1 24 Tf 100 700 Td (SECRET) Tj ET\n1 g\n{cs_op}\n98 688 94 32 re f\n");
        let findings = audit_redactions(&open(one_page(content.as_bytes(), ""))).expect("audit must run");
        assert_eq!(findings.len(), 1, "{cs_op}: {findings:?}");
    }

    // `cs` into Indexed resets fill to index 0 (white hides nothing over black reset, black catches dark cover).
    let white_idx = b"BT /F1 24 Tf 100 700 Td (SECRET) Tj ET\n0 g\n[/Indexed /DeviceRGB 1 <FFFFFF000000>] cs\n98 688 94 32 re f\n";
    let findings = audit_redactions(&open(one_page(white_idx, ""))).expect("audit must run");
    assert_eq!(findings.len(), 1, "index-0 white becomes HiddenUnderWhite: {findings:?}");
    assert_eq!(findings[0].kind, FindingKind::HiddenUnderWhite);

    let black_idx = b"BT /F1 24 Tf 100 700 Td (SECRET) Tj ET\n1 g\n[/Indexed /DeviceRGB 1 <000000FFFFFF>] cs\n98 688 94 32 re f\n";
    let findings = audit_redactions(&open(one_page(black_idx, ""))).expect("audit must run");
    assert_eq!(findings.len(), 1, "index-0 black resets white fill: {findings:?}");
    assert_eq!(findings[0].kind, FindingKind::CoveredText);

    // 2. Unreadable /Indexed lookup stream falls back to Unsupported instead of failing the audit.
    let mut b = Builder::new();
    b.add("<< /Type /Catalog /Pages 2 0 R >>");
    b.add("<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    b.add(
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> /ColorSpace << /BadIdx [/Indexed /DeviceRGB 1 6 0 R] >> >> >>",
    );
    b.add_stream(b"BT /F1 24 Tf 100 700 Td (SECRET) Tj ET\n0 g\n/BadIdx cs\n98 688 94 32 re f\n");
    b.add(FONT);
    b.add_stream_with(b"not-flate", "/Filter /FlateDecode");
    let findings = audit_redactions(&open(b.build())).expect("corrupt lookup stream should not fail audit");
    assert_eq!(findings.len(), 1, "{findings:?}");

    // 3. Oversized /Indexed lookup table + thousands of `q` copies completes without memory blow-up.
    let oversized_hex: String = "00".repeat(65_536);
    let q_ops = "q\n".repeat(5_000);
    let q_tail = "Q\n".repeat(5_000);
    let content =
        format!("BT /F1 24 Tf 100 700 Td (SECRET) Tj ET\n[/Indexed /DeviceRGB 1 <{oversized_hex}>] cs\n{q_ops}0 sc\n98 688 94 32 re f\n{q_tail}");
    let findings = audit_redactions(&open(one_page(content.as_bytes(), ""))).expect("audit must run");
    assert_eq!(findings.len(), 1, "{findings:?}");
}

#[test]
fn view_override_matches_renderer_for_explicitly_off_groups() {
    fn state(event: &str, category: &str) -> (std::collections::HashSet<pdfcraft_cos::ObjRef>, Option<String>) {
        let mut b = Builder::new();
        b.add(&format!(
            "<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [4 0 R 5 0 R 6 0 R] /D << /OFF [4 0 R 5 0 R 6 0 R] /AS [<< /Event /{event} /Category [{category}] /OCGs [4 0 R 5 0 R] >>] >> >> >>",
        ));
        b.add("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 612 792] >>");
        b.add("<< /Type /Page /Parent 2 0 R >>");
        b.add("<< /Type /OCG /Name (On) /Usage << /View << /ViewState /ON >> >> >>");
        b.add("<< /Type /OCG /Name (Off) /Usage << /View << /ViewState /OFF >> >> >>");
        b.add("<< /Type /OCG /Name (Unmanaged) >>");
        b.add("/View");
        crate::cover::off_layers(&open(b.build()))
    }

    let off = |event, category| {
        let (groups, error) = state(event, category);
        assert!(error.is_none(), "{error:?}");
        let mut numbers = groups.iter().map(|group| group.num).collect::<Vec<_>>();
        numbers.sort_unstable();
        numbers
    };
    assert_eq!(off("View", "/Zoom /View"), [5, 6]);
    assert_eq!(off("Print", "/View"), [4, 5, 6]);
    assert_eq!(off("View", "/Zoom"), [4, 5, 6]);
    assert_eq!(off("View", "7 0 R"), [4, 5, 6], "the renderer takes raw category names");
}

#[test]
fn image_copy_policy_keeps_findings_without_revealing_restricted_text() {
    let content = joined(&[IMAGE_TEXT, IMAGE_DRAW]);
    let mut doc = open(gray_image(&content, 0));
    doc.set_encryption(&pdfcraft_cos::NewEncryption {
        algorithm: pdfcraft_cos::Algorithm::Aes256,
        user_password: "",
        owner_password: "owner",
        permissions: -1 ^ 0b1_0000,
        encrypt_metadata: true,
        seed: [7; 32],
    })
    .expect("encrypt");
    let bytes = Arc::new(pdfcraft_cos::write_full(&doc, &Default::default()).expect("save"));
    let user = Document::open_with_password(bytes.clone(), None).expect("open as user");
    let owner = Document::open_with_password(bytes, Some("owner")).expect("open as owner");
    let user = audit_redactions(&user).expect("audit as user");
    let owner = audit_redactions(&owner).expect("audit as owner");
    assert_eq!(user.len(), 1);
    assert_eq!(owner.len(), 1);
    assert_eq!(user[0].rect, owner[0].rect);
    assert!(user[0].covered_text.is_empty());
    assert!(!owner[0].covered_text.is_empty());
}

#[test]
fn image_line_box_fallback_copies_only_earlier_runs() {
    let doc = open(one_page(b"BT /F1 14 Tf 100 700 Td (First) Tj ( later) Tj ET", ""));
    let pages = pdfcraft_model::pages(&doc);
    let mut lines = pdfcraft_edit::glyph_text_lines(&doc, &pages[0]).expect("read text");
    assert_eq!(lines.len(), 1);
    let line = &mut lines[0];
    let image_pos = line.painted_runs().nth(1).expect("later run").0;
    line.ink.clear();
    let mut collected = String::new();
    crate::covered_image_words(line, image_pos, |_| false, &mut collected);
    assert_eq!(collected, "First");
}

#[test]
fn incomplete_parse_keeps_only_established_prefix_paint() {
    // A graphics-only page. The stray delimiter makes the operator reader incomplete.
    let doc = open(one_page(b"0 g 30 30 20 20 re f ] 100 100 20 20 re f", ""));
    let pages = pdfcraft_model::pages(&doc);
    let (covers, error) = crate::cover::filled_rects(&doc, &pages[0].dict, &Default::default(), pages[0].crop(&doc)).expect("walk prefix");
    assert!(error.as_deref().is_some_and(|error| error.contains("incomplete page content parse")));
    assert_eq!(covers.len(), 1);
    assert_eq!(covers[0].rect, [30.0, 30.0, 50.0, 50.0]);
}

#[test]
fn unknown_view_visibility_keeps_only_unconditional_paint() {
    // An ordinary page with separate unconditional and optional rectangles. Inject the
    // analysis failure directly; the fixture does not need to exhaust a real work limit.
    let mut b = Builder::new();
    b.add("<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [5 0 R] /D << >> >> >>");
    b.add("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 612 792] >>");
    b.add("<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /Properties << /Layer 5 0 R >> >> >>");
    b.add_stream(b"0 g 30 30 20 20 re f /OC /Layer BDC 100 100 20 20 re f EMC 200 200 20 20 re f");
    b.add("<< /Type /OCG /Name (Example layer) >>");
    let doc = open(b.build());
    let pages = pdfcraft_model::pages(&doc);
    let page = &pages[0];
    let blank = Default::default();
    let crop = page.crop(&doc);
    assert_eq!(crate::cover::filled_rects(&doc, &page.dict, &blank, crop).expect("known View").0.len(), 3);
    let diagnostic = "injected View analysis limit".to_owned();
    let (covers, error) = crate::cover::filled_rects_with_context(
        &doc,
        &page.dict,
        &blank,
        crop,
        (Default::default(), Some(diagnostic.clone())),
        pdfcraft_cos::DecodeBudget::page(),
        Default::default(),
    )
    .expect("known covers still walked");
    assert_eq!(error, Some(diagnostic));
    assert_eq!(covers.iter().map(|cover| cover.rect).collect::<Vec<_>>(), [[30.0, 30.0, 50.0, 50.0], [200.0, 200.0, 220.0, 220.0]]);
}

#[test]
fn insufficient_decode_allowance_keeps_the_readable_prefix() {
    // The streams are valid. A small injected allowance refuses the second one.
    let first = b"0 g 30 30 20 20 re f";
    let second = b"0 g 100 100 20 20 re f";
    let doc = open(two_streams(first, second));
    let pages = pdfcraft_model::pages(&doc);
    let page = &pages[0];
    let blank = Default::default();
    let crop = page.crop(&doc);
    assert_eq!(crate::cover::filled_rects(&doc, &page.dict, &blank, crop).expect("normal budget").0.len(), 2);
    let (covers, error) = crate::cover::filled_rects_with_context(
        &doc,
        &page.dict,
        &blank,
        crop,
        (Default::default(), None),
        pdfcraft_cos::DecodeBudget::new(first.len(), 1),
        Default::default(),
    )
    .expect("walk decoded prefix");
    assert!(error.is_some(), "unread suffix must not give a clean audit");
    assert_eq!(covers.iter().map(|cover| cover.rect).collect::<Vec<_>>(), [[30.0, 30.0, 50.0, 50.0]]);
}

#[test]
fn refused_page_without_readable_prefix_reports_incomplete_images() {
    // A small valid stream and an injected allowance, not a document exhausting the production bound.
    let doc = open(one_page(b"0 g 30 30 20 20 re f", ""));
    let pages = pdfcraft_model::pages(&doc);
    let page = &pages[0];
    let result = crate::cover::filled_rects_with_context(
        &doc,
        &page.dict,
        &Default::default(),
        page.crop(&doc),
        (Default::default(), None),
        pdfcraft_cos::DecodeBudget::new(1, 1),
        Default::default(),
    );
    assert!(matches!(result, Err(crate::AuditError::Image(_))));
}

#[test]
fn report_limit_retains_only_admitted_findings_and_diagnostic_omits_text() {
    // A small internal allowance, not a document that exhausts the production budget.
    let doc = open(one_page(b"BT /F1 24 Tf 100 700 Td (example) Tj ET 0 g 95 690 120 40 re f 94 689 122 42 re f", ""));
    let expected = audit_redactions(&doc).unwrap();
    assert_eq!(expected.len(), 2);
    let one = std::mem::size_of::<AuditFinding>() + expected[0].covered_text.len();
    let result = crate::audit(&doc, crate::Limits { comparisons: usize::MAX, covered_text: one });
    let error = result.unwrap_err();
    assert!(!format!("{error:?}").contains("example"));
    assert!(matches!(error, crate::AuditError::PartialOutput { findings } if findings == expected[..1]));
    let error = crate::AuditError::PartialImages { reason: "injected read error".into(), findings: expected };
    assert!(!format!("{error:?}").contains("example"));
}

#[test]
fn shared_form_decode_refusal_keeps_confirmed_covers() {
    let path = b"0 g 30 30 20 20 re f";
    let content = joined(&[path, b" /Im Do /Fm Do 100 100 20 20 re f"]);
    let form = "/Subtype /Form /BBox [0 0 612 792]";
    let bytes = image_page(&content, &[0], "/Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8", &[(b"0 g 60 60 20 20 re f", form)]);
    let doc = open(bytes);
    let pages = pdfcraft_model::pages(&doc);
    let page = &pages[0];
    let (covers, error) = crate::cover::filled_rects_with_context(
        &doc,
        &page.dict,
        &Default::default(),
        page.crop(&doc),
        (Default::default(), None),
        pdfcraft_cos::DecodeBudget::new(content.len(), 2),
        Default::default(),
    )
    .expect("readable prefix");
    assert_eq!(covers.iter().map(|cover| cover.rect).collect::<Vec<_>>(), [[30.0, 30.0, 50.0, 50.0]]);
    assert!(error.is_some());
}

#[test]
fn clipping_work_refusal_keeps_existing_cover_and_incomplete_diagnostic() {
    // One ordinary rectangle and a one-sample image. Use an injected tiny work
    // allowance instead of a document that exhausts the production bound.
    let doc = open(gray_image(b"0 g 30 30 20 20 re f q 100 100 10 10 re W n /Im Do Q", 0));
    let pages = pdfcraft_model::pages(&doc);
    let page = &pages[0];
    let (covers, error) = crate::cover::filled_rects_with_context(
        &doc,
        &page.dict,
        &Default::default(),
        page.crop(&doc),
        (Default::default(), None),
        pdfcraft_cos::DecodeBudget::page(),
        crate::image::Budget::with_clip_work(0),
    )
    .expect("readable prefix");
    assert_eq!(covers.iter().map(|cover| cover.rect).collect::<Vec<_>>(), [[30.0, 30.0, 50.0, 50.0]]);
    assert_eq!(error.as_deref(), Some("image clipping work bound exceeded"));
}

#[test]
fn later_unreadable_form_keeps_earlier_page_findings() {
    // A normal two-page fixture; the second has an unsupported form stream
    // filter. No large data or work exhaustion is needed.
    let mut b = Builder::new();
    b.add("<< /Type /Catalog /Pages 2 0 R >>");
    b.add("<< /Type /Pages /Kids [3 0 R 6 0 R] /Count 2 /MediaBox [0 0 612 792] >>");
    b.add("<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>");
    b.add_stream(b"BT /F1 24 Tf 100 700 Td (example) Tj ET 0 g 95 690 120 40 re f");
    b.add(FONT);
    b.add("<< /Type /Page /Parent 2 0 R /Contents 7 0 R /Resources << /XObject << /Fm 8 0 R >> >> >>");
    b.add_stream(b"/Fm Do");
    b.add_stream_with(b"0 g 30 30 20 20 re f", "/Type /XObject /Subtype /Form /BBox [0 0 100 100] /Filter /DCTDecode");
    let result = audit_redactions(&open(b.build()));
    assert!(matches!(result, Err(crate::AuditError::PartialImages { reason, findings })
        if reason.contains("DCTDecode") && findings.len() == 1 && findings[0].page == 0));
}

#[test]
fn later_undecodable_page_keeps_earlier_findings() {
    for contents in ["7 0 R", "[7 0 R]"] {
        let mut b = Builder::new();
        b.add("<< /Type /Catalog /Pages 2 0 R >>");
        b.add("<< /Type /Pages /Kids [3 0 R 6 0 R] /Count 2 /MediaBox [0 0 612 792] >>");
        b.add("<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>");
        b.add_stream(b"BT /F1 24 Tf 100 700 Td (example) Tj ET 0 g 95 690 120 40 re f");
        b.add(FONT);
        b.add(&format!("<< /Type /Page /Parent 2 0 R /Contents {contents} >>"));
        b.add_stream_with(b"unreadable", "/Filter /DCTDecode");
        let result = audit_redactions(&open(b.build()));
        assert!(
            matches!(&result, Err(crate::AuditError::PartialImages { reason, findings })
            if reason.contains("DCTDecode") && findings.len() == 1 && findings[0].page == 0),
            "{result:?}"
        );
    }
}

#[test]
fn later_page_decode_budget_refusal_keeps_earlier_findings() {
    // Two small valid pages; only the second uses a tiny injected cover-reader allowance.
    for contents in ["7 0 R", "[7 0 R]"] {
        let mut b = Builder::new();
        b.add("<< /Type /Catalog /Pages 2 0 R >>");
        b.add("<< /Type /Pages /Kids [3 0 R 6 0 R] /Count 2 /MediaBox [0 0 612 792] >>");
        b.add("<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>");
        b.add_stream(b"BT /F1 24 Tf 100 700 Td (example) Tj ET 0 g 95 690 120 40 re f");
        b.add(FONT);
        b.add(&format!("<< /Type /Page /Parent 2 0 R /Contents {contents} >>"));
        b.add_stream(b"0 g 30 30 20 20 re f");
        let doc = open(b.build());
        let expected = audit_redactions(&doc).expect("ordinary pages");
        assert_eq!(expected.len(), 1);
        assert_eq!(expected[0].page, 0);
        let result = crate::audit_with_page_covers(&doc, crate::Limits::DEFAULT, |n, page, blank_clips, crop| {
            if n == 0 {
                return crate::cover::filled_rects(&doc, page, blank_clips, crop);
            }
            let result = crate::cover::filled_rects_with_context(
                &doc,
                page,
                blank_clips,
                crop,
                crate::cover::off_layers(&doc),
                pdfcraft_cos::DecodeBudget::new(1, 1),
                Default::default(),
            );
            assert!(matches!(&result, Err(crate::AuditError::Image(_))));
            result
        });
        assert!(matches!(&result, Err(crate::AuditError::PartialImages { reason, findings }) if !reason.is_empty() && *findings == expected));
    }
}
