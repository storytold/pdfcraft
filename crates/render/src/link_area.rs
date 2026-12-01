//! Where a link annotation is active, and where its URI action goes.
//!
//! - ISO 32000-2 §12.5.6.5, Table 176: a link's `/QuadPoints` are "the region in which the link
//!   should be activated"; when they are absent, not understood, or any coordinate lies outside
//!   `/Rect`, the activation region is `/Rect`.
//! - ISO 32000-2 §12.6.4.8, Table 211: the catalog's `/URI /Base` is "the base URI that shall be
//!   used in resolving relative URI references" in URI actions.

/// The most quadrilaterals a link's `/QuadPoints` may give before they are not used (the link is
/// then active over its `/Rect`, as for an array that isn't understood).
pub const MAX_LINK_QUADS: usize = 1024;

/// The longest `/URI /Base` that is used. A longer base would only produce an address the link
/// check refuses as too long, so it is ignored.
pub const MAX_URI_BASE_BYTES: usize = 8192;

/// How far (in points) a quadrilateral's corner may lie outside `/Rect` and still count as inside:
/// rounding in the writer, not a different region.
pub(crate) const RECT_SLACK: f32 = 0.01;

/// A link's quadrilaterals from its `/QuadPoints` values (`None` for an entry that isn't a
/// number), or an empty list when the link is active over its whole `/Rect`: no values, a count
/// that isn't a multiple of 8, more than [`MAX_LINK_QUADS`], a value that isn't a finite number,
/// a corner outside `rect` (normalized, `[x0, y0, x1, y1]`), or no quadrilateral that encloses
/// an area.
///
/// A quadrilateral no thicker than [`RECT_SLACK`] (its corners on one line, give or take
/// rounding) is left out: it adds nothing to the region the others make, and kept alone it would
/// leave the link active nowhere. When every quadrilateral is like that, the array is not one
/// that can be used and the link is active over `/Rect`.
pub fn link_quads(values: &[Option<f32>], rect: [f32; 4]) -> Vec<[f32; 8]> {
    if values.is_empty() || !values.len().is_multiple_of(8) || values.len() / 8 > MAX_LINK_QUADS {
        return Vec::new();
    }
    let mut numbers = Vec::with_capacity(values.len());
    for v in values {
        match v {
            Some(n) if n.is_finite() => numbers.push(*n),
            _ => return Vec::new(),
        }
    }
    let [x0, y0, x1, y1] = rect;
    let inside = numbers
        .as_chunks::<2>()
        .0
        .iter()
        .all(|[x, y]| *x >= x0 - RECT_SLACK && *x <= x1 + RECT_SLACK && *y >= y0 - RECT_SLACK && *y <= y1 + RECT_SLACK);
    if !inside {
        return Vec::new();
    }
    numbers.as_chunks::<8>().0.iter().filter(|q| encloses_area(q)).copied().collect()
}

/// Whether the quadrilateral `q` (`x1 y1 … x4 y4`, finite) is thicker than [`RECT_SLACK`]: one of
/// the four triangles its corners make (whose union [`quad_contains`] tests) is more than that
/// high over its longest side. Worked in `f64`, where products of finite `f32` values neither
/// overflow nor become NaN.
fn encloses_area(q: &[f32; 8]) -> bool {
    let p = [[q[0], q[1]], [q[2], q[3]], [q[4], q[5]], [q[6], q[7]]].map(|[x, y]| [f64::from(x), f64::from(y)]);
    let len = |u: [f64; 2], v: [f64; 2]| (v[0] - u[0]).hypot(v[1] - u[1]);
    [[0, 1, 2], [0, 1, 3], [0, 2, 3], [1, 2, 3]].iter().any(|&[a, b, c]| match (p.get(a), p.get(b), p.get(c)) {
        (Some(&a), Some(&b), Some(&c)) => {
            // Twice the triangle's area is its longest side times its height over that side.
            let twice_area = ((b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])).abs();
            let longest = len(a, b).max(len(b, c)).max(len(c, a));
            twice_area > f64::from(RECT_SLACK) * longest
        }
        _ => false,
    })
}

/// Whether the point `(x, y)` lies in the quadrilateral `q` (`x1 y1 … x4 y4`), edges included.
/// Writers disagree on the corners' order (the specification says counterclockwise, text-markup
/// writers often go top-left, top-right, bottom-left, bottom-right), so the quadrilateral is taken
/// as the area its four corners enclose: the union of the four triangles they make.
pub fn quad_contains(q: &[f32; 8], x: f32, y: f32) -> bool {
    if !(x.is_finite() && y.is_finite()) {
        return false;
    }
    let p = [[q[0], q[1]], [q[2], q[3]], [q[4], q[5]], [q[6], q[7]]];
    [[0, 1, 2], [0, 1, 3], [0, 2, 3], [1, 2, 3]].iter().any(|&[a, b, c]| match (p.get(a), p.get(b), p.get(c)) {
        (Some(a), Some(b), Some(c)) => triangle_contains(*a, *b, *c, [x, y]),
        _ => false,
    })
}

/// Worked in `f64`, like [`encloses_area`]: in `f32` the cross products of far-apart finite
/// corners overflow to infinity and their differences to NaN, which no sign test rejects.
fn triangle_contains(a: [f32; 2], b: [f32; 2], c: [f32; 2], p: [f32; 2]) -> bool {
    let [a, b, c, p] = [a, b, c, p].map(|[x, y]| [f64::from(x), f64::from(y)]);
    let cross = |o: [f64; 2], u: [f64; 2], v: [f64; 2]| (u[0] - o[0]) * (v[1] - o[1]) - (u[1] - o[1]) * (v[0] - o[0]);
    // A triangle with no area holds no point (it would otherwise hold its whole line).
    if cross(a, b, c) == 0.0 {
        return false;
    }
    let (d1, d2, d3) = (cross(a, b, p), cross(b, c, p), cross(c, a, p));
    let negative = d1 < 0.0 || d2 < 0.0 || d3 < 0.0;
    let positive = d1 > 0.0 || d2 > 0.0 || d3 > 0.0;
    !(negative && positive)
}

/// Whether `s` begins with an RFC 3986 scheme (`ALPHA *( ALPHA / DIGIT / "+" / "-" / "." ) ":"`),
/// so it is an absolute URI rather than a relative reference.
fn has_scheme(s: &str) -> bool {
    s.split_once(':').is_some_and(|(scheme, _)| {
        scheme.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
            && scheme.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    })
}

/// The address a URI action goes to when the document's catalog gives `base` (`/URI /Base`):
/// a relative reference (`page.html`, `../a/`, `?q=1`, `//host/x`) resolved against it by
/// RFC 3986 §5 (the WHATWG URL rules, which the browser applies too). `None` when the address is
/// used as written: it already has a scheme (`https:`, `mailto:`, `javascript:`…), there is no
/// usable base, or the result wouldn't be a web address.
///
/// Only a web (`http`, `https`) base is used, and the result must keep the base's scheme, so a
/// base never turns a relative link into a `file:`, `javascript:` or other address. An address
/// with control characters or whitespace other than a plain space is left as written, since the
/// URL rules would drop them and read what is left (`java\nscript:`) differently. Either way the
/// address still goes through the same check and confirmation as any other link.
pub fn resolve_uri(base: Option<&str>, raw: &str) -> Option<String> {
    let reference = raw.trim();
    let base = base?.trim();
    if reference.is_empty() || base.len() > MAX_URI_BASE_BYTES || has_scheme(reference) {
        return None;
    }
    let hidden = |s: &str| s.chars().any(|c| c.is_control() || (c.is_whitespace() && c != ' '));
    // The base must name its host as written (`https://host/…`): the URL rules would also accept
    // `https:///host/` or `https:host/`, which no link check reads as a web address.
    let names_host = base.split_once("://").is_some_and(|(_, rest)| !rest.starts_with(['/', '\\']));
    if hidden(reference) || hidden(base) || !names_host {
        return None;
    }
    let base = url::Url::parse(base).ok()?;
    if !matches!(base.scheme(), "http" | "https") || base.host().is_none() {
        return None;
    }
    let resolved = base.join(reference).ok()?;
    (resolved.scheme() == base.scheme() && resolved.host().is_some()).then(|| resolved.to_string())
}

/// The destination in PDF open parameters after a file name (#3425): `page` (1-based),
/// `nameddest`, or a bare named destination. The last supported parameter wins; unsupported or
/// unusable parameters leave the default view.
pub fn pdf_open_destination(fragment: &str) -> crate::RemoteDestination {
    pdf_open_destination_with(fragment, str::to_string)
}

/// The same parameters in a URI fragment. Split the literal separators first, then percent-decode
/// each value: `%26`, `%23` and `%3D` belong to a destination name rather than separating it.
fn uri_pdf_open_destination(fragment: &str) -> crate::RemoteDestination {
    pdf_open_destination_with(fragment, |value| String::from_utf8(percent_decode(value.as_bytes())).unwrap_or_else(|_| value.to_string()))
}

fn pdf_open_destination_with(fragment: &str, decode: impl Fn(&str) -> String) -> crate::RemoteDestination {
    if !fragment.contains('=') {
        return if fragment.is_empty() { crate::RemoteDestination::Default } else { crate::RemoteDestination::Named(decode(fragment)) };
    }
    let mut destination = crate::RemoteDestination::Default;
    for (key, value) in fragment.split(['&', '#']).filter_map(|p| p.split_once('=')) {
        let value = decode(value);
        if key.eq_ignore_ascii_case("page") {
            if let Some(page) = value.trim().parse::<usize>().ok().and_then(|n| n.checked_sub(1)) {
                destination = crate::RemoteDestination::Page { page, view: crate::DestView::Top };
            }
        } else if key.eq_ignore_ascii_case("nameddest") && !value.is_empty() {
            destination = crate::RemoteDestination::Named(value);
        }
    }
    destination
}

/// The PDF file and destination a URI action names with a relative reference when the document
/// gives no `/URI /Base` (#7955): `01_Contract%20lease.pdf#page=12`, as Word's Save as PDF writes
/// a link to an exhibit beside the brief. ISO 32000-2 §12.6.4.8 (Table 211, `Base`) reads such a
/// reference relative to the document itself, so it is the remote Go-To to that file that it
/// amounts to, opened in PdfCraft through the same checks as one, never by the operating system.
/// The path is percent-decoded and its query is left out; the fragment keeps PdfCraft's supported
/// PDF open parameters. `None` for anything else: an address with a scheme (`C:` included), an
/// absolute or network path (`/x.pdf`, `//host/x.pdf`), one whose decoded path holds a colon or a
/// control character, and a file that isn't a `.pdf`.
pub fn relative_pdf_uri(raw: &str) -> Option<(String, crate::RemoteDestination)> {
    let reference = raw.trim();
    if has_scheme(reference) || reference.starts_with(['/', '\\']) {
        return None;
    }
    let (before_fragment, fragment) = reference.split_once('#').map_or((reference, ""), |(path, fragment)| (path, fragment));
    let path = before_fragment.split('?').next()?;
    let file = String::from_utf8(percent_decode(path.as_bytes())).ok()?;
    if file.starts_with(['/', '\\']) || file.contains(':') || file.chars().any(char::is_control) {
        return None;
    }
    let name = file.rsplit(['/', '\\']).next()?;
    (name.len() > 4 && name.to_ascii_lowercase().ends_with(".pdf")).then(|| (file, uri_pdf_open_destination(fragment)))
}

/// Decode `%XX` escapes. A `%` not followed by two hex digits is kept as it is.
fn percent_decode(s: &[u8]) -> Vec<u8> {
    let hex = |b: Option<&u8>| b.and_then(|b| char::from(*b).to_digit(16)).and_then(|d| u8::try_from(d).ok());
    let mut out = Vec::with_capacity(s.len());
    let mut i = 0;
    while let Some(&b) = s.get(i) {
        if b == b'%'
            && let (Some(hi), Some(lo)) = (hex(s.get(i + 1)), hex(s.get(i + 2)))
        {
            out.push(hi << 4 | lo);
            i += 3;
        } else {
            out.push(b);
            i += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = "https://example.com/base/";

    #[test]
    fn relative_references_resolve_against_the_base() {
        let r = |raw: &str| resolve_uri(Some(BASE), raw);
        assert_eq!(r("page.html").as_deref(), Some("https://example.com/base/page.html"));
        assert_eq!(r("  page.html ").as_deref(), Some("https://example.com/base/page.html"), "trimmed like any link");
        assert_eq!(r("../up.html").as_deref(), Some("https://example.com/up.html"));
        assert_eq!(r("/root.html").as_deref(), Some("https://example.com/root.html"));
        assert_eq!(r("?q=1").as_deref(), Some("https://example.com/base/?q=1"));
        assert_eq!(r("#part").as_deref(), Some("https://example.com/base/#part"));
        assert_eq!(r("a/b:c").as_deref(), Some("https://example.com/base/a/b:c"), "a colon after a slash is no scheme");
        // A network-path reference names its own host; the confirmation shows that host.
        assert_eq!(r("//other.example/x").as_deref(), Some("https://other.example/x"));
        assert_eq!(resolve_uri(Some("http://example.com/dir/file.pdf"), "next.pdf").as_deref(), Some("http://example.com/dir/next.pdf"));
    }

    #[test]
    fn absolute_addresses_and_missing_bases_are_used_as_written() {
        for raw in ["https://example.org/x", "HTTP://example.org", "mailto:a@example.org", "javascript:alert(1)", "file:///etc/passwd", "C:\\x.pdf"] {
            assert_eq!(resolve_uri(Some(BASE), raw), None, "{raw}");
        }
        assert_eq!(resolve_uri(None, "page.html"), None);
        assert_eq!(resolve_uri(Some(BASE), ""), None);
        assert_eq!(resolve_uri(Some(BASE), "   "), None);
    }

    /// #7955: a relative reference to a PDF is that file, decoded; nothing that could name a file
    /// elsewhere, or anything but a PDF, is.
    #[test]
    fn a_relative_reference_to_a_pdf_names_that_file() {
        let r = relative_pdf_uri;
        let default = crate::RemoteDestination::Default;
        assert_eq!(r("01_Contratto%20locazione.pdf"), Some(("01_Contratto locazione.pdf".into(), default.clone())));
        assert_eq!(
            r(" docs/02%C3%A8.PDF#page=2 "),
            Some(("docs/02è.PDF".into(), crate::RemoteDestination::Page { page: 1, view: crate::DestView::Top })),
            "trimmed, UTF-8, and the page destination kept"
        );
        assert_eq!(
            r("../exhibits/03.pdf?x=1#nameddest=Details%20%26%20Notes%23A%3D1"),
            Some(("../exhibits/03.pdf".into(), crate::RemoteDestination::Named("Details & Notes#A=1".into()))),
            "no query; the resolver checks the climb; decode after splitting the named destination"
        );
        assert_eq!(r("appendix.pdf#Section%201"), Some(("appendix.pdf".into(), crate::RemoteDestination::Named("Section 1".into()))));
        assert_eq!(r("appendix.pdf#page=%32"), Some(("appendix.pdf".into(), crate::RemoteDestination::Page { page: 1, view: crate::DestView::Top })));
        for refused in [
            "https://example.org/a.pdf",
            "file:///etc/a.pdf",
            "C:/docs/a.pdf",
            "/abs/a.pdf",
            "//host/share/a.pdf",
            "\\\\host\\share\\a.pdf",
            "%2Fabs/a.pdf",
            "c%3A/docs/a.pdf",
            "a%0A.pdf",
            "%FF.pdf",
            "photo.jpg",
            "a.pdf.exe",
            ".pdf",
            "",
        ] {
            assert_eq!(r(refused), None, "{refused}");
        }
    }

    #[test]
    fn a_base_that_is_not_a_web_address_is_not_used() {
        for base in [
            "file:///C:/docs/",
            "javascript:alert(1)//",
            "data:text/html,x/",
            "mailto:a@example.org",
            "smb://server/share/",
            "relative/base/",
            "",
            "https://",
            "https:///nohost/",
            "https:nohost/",
            "https:\\\\nohost/",
            "https://exa\nmple.com/",
        ] {
            assert_eq!(resolve_uri(Some(base), "page.html"), None, "{base:?}");
        }
        let long = format!("https://example.com/{}/", "a".repeat(MAX_URI_BASE_BYTES));
        assert_eq!(resolve_uri(Some(&long), "page.html"), None);
    }

    #[test]
    fn hidden_characters_never_make_a_scheme() {
        // The URL rules drop tabs and newlines, which would read these as `javascript:`.
        for raw in ["java\nscript:alert(1)", "java\tscript:alert(1)", "\u{0}javascript:alert(1)", "page\u{2028}.html"] {
            assert_eq!(resolve_uri(Some(BASE), raw), None, "{raw:?}");
        }
    }

    #[test]
    fn quads_inside_the_rect_are_used() {
        let rect = [10.0, 10.0, 200.0, 30.0];
        let q = [10.0, 10.0, 60.0, 10.0, 60.0, 30.0, 10.0, 30.0].map(Some);
        assert_eq!(link_quads(&q, rect), vec![[10.0, 10.0, 60.0, 10.0, 60.0, 30.0, 10.0, 30.0]]);
        let two: Vec<Option<f32>> = q.iter().chain(q.iter()).copied().collect();
        assert_eq!(link_quads(&two, rect).len(), 2);
    }

    #[test]
    fn quads_that_are_not_understood_fall_back_to_the_rect() {
        let rect = [10.0, 10.0, 200.0, 30.0];
        let good = [10.0, 10.0, 60.0, 10.0, 60.0, 30.0, 10.0, 30.0];
        assert!(link_quads(&[], rect).is_empty());
        assert!(link_quads(&good[..7].iter().copied().map(Some).collect::<Vec<_>>(), rect).is_empty(), "not a multiple of 8");
        let mut odd: Vec<Option<f32>> = good.map(Some).to_vec();
        odd.push(Some(1.0));
        assert!(link_quads(&odd, rect).is_empty());
        let mut not_number = good.map(Some);
        not_number[3] = None;
        assert!(link_quads(&not_number, rect).is_empty());
        let mut nan = good.map(Some);
        nan[0] = Some(f32::NAN);
        assert!(link_quads(&nan, rect).is_empty());
        // A /Rect too large for f32 would hold an infinite corner.
        let mut infinite = good.map(Some);
        infinite[2] = Some(f32::INFINITY);
        assert!(link_quads(&infinite, [f32::NEG_INFINITY, f32::NEG_INFINITY, f32::INFINITY, f32::INFINITY]).is_empty());
        let mut outside = good.map(Some);
        outside[2] = Some(250.0);
        assert!(link_quads(&outside, rect).is_empty(), "a corner outside /Rect");
        let mut below = good.map(Some);
        below[1] = Some(9.0);
        assert!(link_quads(&below, rect).is_empty(), "a corner below /Rect");
        let too_many: Vec<Option<f32>> = std::iter::repeat_n(good.map(Some), MAX_LINK_QUADS + 1).flatten().collect();
        assert!(link_quads(&too_many, rect).is_empty());
        let most: Vec<Option<f32>> = std::iter::repeat_n(good.map(Some), MAX_LINK_QUADS).flatten().collect();
        assert_eq!(link_quads(&most, rect).len(), MAX_LINK_QUADS);
    }

    #[test]
    fn quads_with_no_area_are_left_out() {
        let rect = [10.0, 10.0, 200.0, 30.0];
        let good = [10.0, 10.0, 60.0, 10.0, 60.0, 30.0, 10.0, 30.0];
        // Corners on one line, all at one point, and a sliver thinner than the slack.
        let line = [10.0, 20.0, 60.0, 20.0, 60.0, 20.0, 10.0, 20.0];
        let point = [30.0, 20.0, 30.0, 20.0, 30.0, 20.0, 30.0, 20.0];
        let sliver = [10.0, 20.0, 60.0, 20.0, 60.0, 20.005, 10.0, 20.005];
        for flat in [line, point, sliver] {
            assert!(link_quads(&flat.map(Some), rect).is_empty(), "{flat:?} alone: active over /Rect");
            let mixed: Vec<Option<f32>> = flat.iter().chain(good.iter()).map(|v| Some(*v)).collect();
            assert_eq!(link_quads(&mixed, rect), vec![good], "{flat:?} beside a usable quad");
        }
        // Thicker than the slack is a region, however thin.
        let thin = [10.0, 20.0, 60.0, 20.0, 60.0, 20.05, 10.0, 20.05];
        assert_eq!(link_quads(&thin.map(Some), rect), vec![thin]);
        // A triangle (two corners shared) still encloses an area.
        let triangle = [10.0, 10.0, 60.0, 10.0, 60.0, 30.0, 60.0, 30.0];
        assert_eq!(link_quads(&triangle.map(Some), rect), vec![triangle]);
        // The largest finite values neither overflow nor turn to NaN.
        let all = [f32::MIN, f32::MIN, f32::MAX, f32::MAX];
        let huge = [f32::MIN, f32::MIN, f32::MAX, f32::MIN, f32::MAX, f32::MAX, f32::MIN, f32::MAX];
        assert_eq!(link_quads(&huge.map(Some), all), vec![huge]);
        let huge_line = [f32::MIN, f32::MIN, f32::MAX, f32::MAX, f32::MAX, f32::MAX, f32::MIN, f32::MIN];
        assert!(link_quads(&huge_line.map(Some), all).is_empty());
    }

    #[test]
    fn a_quad_holds_its_area_in_any_corner_order() {
        // Counterclockwise from the bottom left, as the specification writes them.
        let ccw = [10.0, 10.0, 60.0, 10.0, 60.0, 30.0, 10.0, 30.0];
        // Top-left, top-right, bottom-left, bottom-right, as text-markup writers often do.
        let z = [10.0, 30.0, 60.0, 30.0, 10.0, 10.0, 60.0, 10.0];
        for q in [ccw, z] {
            assert!(quad_contains(&q, 30.0, 20.0));
            assert!(quad_contains(&q, 10.0, 10.0), "corners count");
            assert!(quad_contains(&q, 60.0, 20.0), "edges count");
            assert!(!quad_contains(&q, 100.0, 20.0), "right of the quad");
            assert!(!quad_contains(&q, 30.0, 31.0), "above the quad");
            assert!(!quad_contains(&q, 9.0, 20.0), "left of the quad");
            assert!(!quad_contains(&q, 30.0, 9.0), "below the quad");
        }
        // A tilted quad: the corner of its bounding box is outside it.
        let diamond = [50.0, 0.0, 100.0, 50.0, 50.0, 100.0, 0.0, 50.0];
        assert!(quad_contains(&diamond, 50.0, 50.0));
        assert!(!quad_contains(&diamond, 5.0, 5.0));
        // A quad with no area holds nothing.
        let flat = [0.0, 0.0, 10.0, 0.0, 20.0, 0.0, 30.0, 0.0];
        assert!(!quad_contains(&flat, 5.0, 0.0));
        assert!(!quad_contains(&ccw, f32::NAN, 20.0), "a point that isn't a number is nowhere");
    }

    #[test]
    fn a_quad_with_extreme_corners_holds_only_its_area() {
        // In f32 the cross products overflow (inf, and inf - inf = NaN), which passed every sign
        // test and put (1.5e20, 1.5e20), outside the triangle, inside it.
        let q = [0.0, 0.0, 2e20, 0.0, 0.0, 2e20, 0.0, 0.0];
        assert_eq!(link_quads(&q.map(Some), [0.0, 0.0, 3e20, 3e20]), vec![q], "kept by the area check");
        assert!(!quad_contains(&q, 1.5e20, 1.5e20), "beyond the long edge");
        assert!(!quad_contains(&q, 3e20, 1.0), "right of the triangle");
        assert!(quad_contains(&q, 0.5e20, 0.5e20));
        assert!(quad_contains(&q, 1.0, 1.0));
        let max = [0.0, 0.0, f32::MAX, 0.0, 0.0, f32::MAX, 0.0, 0.0];
        assert!(!quad_contains(&max, f32::MAX, f32::MAX));
        assert!(quad_contains(&max, 1.0, 1.0));
    }
}
