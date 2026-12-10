use super::{Dict, Document, Family, Object, PdfString, Rect, Rounded, Stream};
use crate::layout::{Dash, Tones};
use crate::model::Cap;

/// Width and height of a JPEG from its first frame header (SOF0–SOF15, not the DNL/JPG/DAC/DHT
/// markers). `None` for anything else.
pub fn jpeg_size(data: &[u8]) -> Option<(u32, u32)> {
    jpeg_frame(data).map(|(w, h, _)| (w, h))
}

fn jpeg_frame(data: &[u8]) -> Option<(u32, u32, u8)> {
    jpeg_info(data).map(|(w, h, c, _)| (w, h, c))
}

/// The SHA-256 of a picture's bytes, to find its XObject again.
pub(super) fn content_hash(data: &[u8]) -> [u8; 32] {
    use sha2::Digest;
    sha2::Sha256::digest(data).into()
}

pub(super) fn hex32(h: &[u8; 32]) -> Vec<u8> {
    h.iter().flat_map(|b| format!("{b:02x}").into_bytes()).collect()
}

pub(super) fn parse_hex32(s: &[u8]) -> Option<[u8; 32]> {
    let mut out = [0u8; 32];
    if s.len() != 64 || !s.iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    for (o, pair) in out.iter_mut().zip(s.as_chunks::<2>().0) {
        *o = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
    }
    Some(out)
}

/// Width, height, components and whether an Adobe APP14 segment is present (such CMYK JPEGs
/// store inverted values).
pub(super) fn jpeg_info(data: &[u8]) -> Option<(u32, u32, u8, bool)> {
    if data.get(0..2)? != [0xFF, 0xD8] {
        return None;
    }
    let mut i = 2usize;
    let mut guard = 0;
    let mut adobe = false;
    while i + 4 <= data.len() && guard < 10_000 {
        guard += 1;
        if *data.get(i)? != 0xFF {
            i += 1;
            continue;
        }
        let marker = *data.get(i + 1)?;
        if marker == 0xFF {
            i += 1;
            continue;
        }
        if (0xD0..=0xD9).contains(&marker) || marker == 0x01 {
            i += 2;
            continue;
        }
        let len = u16::from_be_bytes([*data.get(i + 2)?, *data.get(i + 3)?]) as usize;
        if marker == 0xEE && data.get(i + 4..i + 9) == Some(b"Adobe") {
            adobe = true;
        }
        let sof = matches!(marker, 0xC0..=0xCF) && !matches!(marker, 0xC4 | 0xC8 | 0xCC);
        if sof {
            let h = u16::from_be_bytes([*data.get(i + 5)?, *data.get(i + 6)?]) as u32;
            let w = u16::from_be_bytes([*data.get(i + 7)?, *data.get(i + 8)?]) as u32;
            let comps = *data.get(i + 9)?;
            return (w > 0 && h > 0).then_some((w, h, comps, adobe));
        }
        i = i.checked_add(2)?.checked_add(len.max(2))?;
    }
    None
}

/// Format a number for content streams.
pub(super) fn n(v: f64) -> String {
    let v = if v.is_finite() { v } else { 0.0 };
    let s = format!("{:.3}", if v.abs() < 5e-4 { 0.0 } else { v });
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.into() }
}

pub(super) fn rgb(c: [f64; 3]) -> String {
    format!("{} {} {}", n(c[0]), n(c[1]), n(c[2]))
}

pub(super) fn rgb_array(c: [f64; 3]) -> Object {
    Object::Array(c.iter().map(|v| Object::Real(v.clamp(0.0, 1.0))).collect())
}

pub(super) fn standard_font(base: &str) -> Object {
    let mut f = Dict::new();
    f.set(b"Type".to_vec(), Object::name("Font"));
    f.set(b"Subtype".to_vec(), Object::name("Type1"));
    f.set(b"BaseFont".to_vec(), Object::name(base));
    f.set(b"Encoding".to_vec(), Object::name("WinAnsiEncoding"));
    Object::Dict(f)
}

/// Every face the content streams or `/DA` strings may name.
pub(super) fn all_faces() -> Vec<(&'static str, &'static str)> {
    let mut out = Vec::new();
    for fam in [Family::Helvetica, Family::Courier, Family::Times] {
        for (b, i) in [(false, false), (true, false), (false, true), (true, true)] {
            out.push((fam.resource_name(b, i), fam.base_font(b, i)));
        }
    }
    out
}

/// The cap and dash operators, each followed by a space, for a stroke `w` wide: none for a
/// solid line with butt ends. A dash's pattern is what shows, in widths of the line; a round
/// or square cap reaches half the width past each end of a dash, so each dash is shortened and
/// each gap widened by the width, which keeps the period and what shows (a dotted line becomes
/// round or square dots).
pub(crate) fn stroke_style(dash: Dash, cap: Cap, w: f64) -> String {
    let mut s = String::from(match cap {
        Cap::Butt => "",
        Cap::Round => "1 J ",
        Cap::Square => "2 J ",
    });
    let pattern = dash.pattern();
    if !pattern.is_empty() {
        let reach = cap != Cap::Butt;
        let lengths: Vec<String> = pattern
            .iter()
            .enumerate()
            .map(|(i, u)| match (reach, i % 2 == 0) {
                (true, true) => n((u * w - w).max(0.0)),
                (true, false) => n(u * w + w),
                _ => n(u * w),
            })
            .collect();
        s.push_str(&format!("[{}] 0 d ", lengths.join(" ")));
    }
    s
}

/// The content that draws rounded box `r` on a page `page_h` tall: its fill along its curves,
/// then its edge inside it. A side a page break cut has no edge.
pub(crate) fn rounded(r: &Rounded, page_h: f64) -> String {
    let mut c = String::new();
    if let Some(color) = r.fill {
        c.push_str(&format!("{} rg {}f\n", rgb(color), outline(r.rect, r.radii, r.inverted, (false, false), page_h)));
    }
    if let Some((w, color, dash)) = r.edge {
        match r.tones {
            None => {
                let path = edge_path(r, w / 2.0, page_h);
                c.push_str(&format!("q {} RG {} w {}{path}S Q\n", rgb(color), n(w), stroke_style(dash, Cap::Butt, w)));
            }
            // As a square box's bevel: the outer half of the edge in the outer step's greys, the
            // inner half in the inner bevel's. Each tone is clipped to its side of the whole box's
            // top-right to bottom-left diagonal.
            Some(Tones { upper, lower, outer, frame }) => {
                let h = w / 2.0;
                let style = stroke_style(dash, Cap::Butt, h);
                let [above, below] = tone_clips(frame, w);
                for ((up, low), centre) in [(outer, h / 2.0), ((upper, lower), 1.5 * h)] {
                    let path = edge_path(r, centre, page_h);
                    for (side, tone) in [(&above, up), (&below, low)] {
                        let clip = path_of(side, page_h);
                        c.push_str(&format!("q {clip}W n {} RG {} w {style}{path}S Q\n", rgb(tone), n(h)));
                    }
                }
            }
        }
    }
    c
}

/// The parts of the plane above and below the diagonal of `frame` from its top-right to its
/// bottom-left corner, each as far as a stroke `w` wide around the frame reaches: two
/// parallelograms on the diagonal itself, so a box that isn't square splits its tones where its
/// own corners are.
fn tone_clips(frame: Rect, w: f64) -> [[(f64, f64); 4]; 2] {
    let (fw, fh) = if frame.w + frame.h > 0.0 { (frame.w, frame.h) } else { (w, w) };
    // Along the diagonal (to the top-right), past both corners by at least the stroke's reach.
    let s = if fw + fh > 0.0 { 2.0 * w / (fw + fh) } else { 0.0 };
    let (vx, vy) = (fw * s, -fh * s);
    let a = (frame.right() + vx, frame.y + vy);
    let b = (frame.x - vx, frame.bottom() - vy);
    // Away from the diagonal, towards the top-left, past the farthest corner and the stroke.
    let t = 1.0 + s;
    let (nx, ny) = (-fh * t, -fw * t);
    [[a, b, (b.0 + nx, b.1 + ny), (a.0 + nx, a.1 + ny)], [a, b, (b.0 - nx, b.1 - ny), (a.0 - nx, a.1 - ny)]]
}

/// The path of a line `d` inside rounded box `r`, on a page `page_h` tall: a corner curving
/// around the box tightens by as much, and one curving into it widens. A side a page break cut
/// is left out, and the line runs to the cut there.
fn edge_path(r: &Rounded, d: f64, page_h: f64) -> String {
    let top = if r.open_top { 0.0 } else { d };
    let bottom = if r.open_bottom { 0.0 } else { d };
    let inset = Rect::new(r.rect.x + d, r.rect.y + top, (r.rect.w - 2.0 * d).max(0.0), (r.rect.h - top - bottom).max(0.0));
    let most = inset.w.min(inset.h) / 2.0;
    let radii: [f64; 4] = std::array::from_fn(|i| match (r.radii[i], r.inverted[i]) {
        (v, _) if v <= 0.0 => 0.0,
        (v, true) => (v + d).min(most),
        (v, false) => (v - d).clamp(0.0, most),
    });
    outline(inset, radii, r.inverted, (r.open_top, r.open_bottom), page_h)
}

/// Polygon `points` (top-left based, on a page `page_h` tall) filled in `color`.
pub(crate) fn polygon(points: &[(f64, f64)], color: [f64; 3], page_h: f64) -> String {
    if points.len() < 3 {
        return String::new();
    }
    format!("{} rg {}f\n", rgb(color), path_of(points, page_h))
}

/// The closed path through `points`, ending with a space for the paint operator.
fn path_of(points: &[(f64, f64)], page_h: f64) -> String {
    let mut s = String::new();
    for (i, p) in points.iter().enumerate() {
        s.push_str(&format!("{} {} {} ", n(p.0), n(page_h - p.1), if i == 0 { "m" } else { "l" }));
    }
    s.push_str("h ");
    s
}

/// The path around `rect` (top-left based, on a page `page_h` tall) with the corners `radii`
/// (top-left, top-right, bottom-right, bottom-left), each curving around the box or, when
/// `inverted`, into it. `open` leaves out the top or bottom side (and doesn't close the path):
/// those are where a page break cut the box. Ends with a space, for the paint operator.
fn outline(rect: Rect, radii: [f64; 4], inverted: [bool; 4], open: (bool, bool), page_h: f64) -> String {
    let (x0, y0, x1, y1) = (rect.x, rect.y, rect.right(), rect.bottom());
    let pt = |q: (f64, f64)| format!("{} {}", n(q.0), n(page_h - q.1));
    // Corner `i`: its point, then where its curve starts and ends, going clockwise.
    let corner = |i: usize| {
        let r = radii.get(i).copied().unwrap_or(0.0);
        match i {
            0 => ((x0, y0), (x0, y0 + r), (x0 + r, y0)),
            1 => ((x1, y0), (x1 - r, y0), (x1, y0 + r)),
            2 => ((x1, y1), (x1, y1 - r), (x1 - r, y1)),
            _ => ((x0, y1), (x0 + r, y1), (x0, y1 - r)),
        }
    };
    // Corner `i`'s curve, from its start: a quarter circle as one Bézier curve.
    let curve = |i: usize| {
        if radii.get(i).copied().unwrap_or(0.0) <= 0.0 {
            return String::new();
        }
        let (p, a, b) = corner(i);
        const K: f64 = 0.5523;
        let (c1, c2) = if inverted.get(i).copied().unwrap_or(false) {
            // Centred on the corner itself.
            ((a.0 + (b.0 - p.0) * K, a.1 + (b.1 - p.1) * K), (b.0 + (a.0 - p.0) * K, b.1 + (a.1 - p.1) * K))
        } else {
            ((a.0 + (p.0 - a.0) * K, a.1 + (p.1 - a.1) * K), (b.0 + (p.0 - b.0) * K, b.1 + (p.1 - b.1) * K))
        };
        format!("{} {} {} c ", pt(c1), pt(c2), pt(b))
    };
    // Along corners `from`, joining them with straight sides.
    let along = |from: &[usize]| {
        let mut s = String::new();
        for &i in from {
            s.push_str(&format!("{} l {}", pt(corner(i).1), curve(i)));
        }
        s
    };
    match open {
        (false, false) => format!("{} m {}{}{}{}h ", pt(corner(0).1), curve(0), along(&[1]), along(&[2]), along(&[3])),
        (true, false) => format!("{} m {}{} l ", pt((x1, y0)), along(&[2, 3]), pt((x0, y0))),
        (false, true) => format!("{} m {}{} l ", pt((x0, y1)), along(&[0, 1]), pt((x1, y1))),
        (true, true) => format!("{} m {} l {} m {} l ", pt((x0, y0)), pt((x0, y1)), pt((x1, y0)), pt((x1, y1))),
    }
}

/// A PDF appearance-state name for a check button's on value.
pub(super) fn state_name(on: &str) -> String {
    let s: String = on.trim().chars().map(|c| if c.is_whitespace() || "()<>[]{}/%#".contains(c) || c.is_control() { '_' } else { c }).collect();
    if s.is_empty() || s == "Off" { "Yes".into() } else { s }
}

pub(super) fn empty_form(doc: &mut Document, w: f64, h: f64) -> Object {
    let mut d = Dict::new();
    d.set(b"Type".to_vec(), Object::name("XObject"));
    d.set(b"Subtype".to_vec(), Object::name("Form"));
    d.set(b"BBox".to_vec(), Object::Array([0.0, 0.0, w, h].iter().map(|v| Object::Real(*v)).collect()));
    Object::Ref(doc.add(Object::Stream(Stream::from_raw(d, Vec::new()))))
}

/// `s` as a JavaScript string literal, quotes included: a quote, a backslash or a line break in
/// it stays text instead of ending the string and running as code.
pub(super) fn js_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            c if c.is_control() || c == '\u{2028}' || c == '\u{2029}' => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub(super) fn js_action(js: &str) -> Object {
    let mut a = Dict::new();
    a.set(b"S".to_vec(), Object::name("JavaScript"));
    a.set(b"JS".to_vec(), Object::String(PdfString::literal(js.as_bytes().to_vec())));
    Object::Dict(a)
}

#[cfg(test)]
mod js_string_tests {
    use super::js_string;

    /// A date pattern that tries to close the string and run code stays one string literal.
    #[test]
    fn a_pattern_cannot_leave_its_string() {
        assert_eq!(js_string("yyyy-mm-dd"), "\"yyyy-mm-dd\"");
        assert_eq!(js_string("x\");app.alert(1);//"), "\"x\\\");app.alert(1);//\"");
        assert_eq!(js_string("a\\\nb\u{2028}"), "\"a\\\\\\u000ab\\u2028\"");
    }
}

#[cfg(test)]
pub(crate) mod edge_tests {
    use super::{Rect, Rounded, rounded, tone_clips};
    use crate::layout::{Dash, Tones};

    /// Whether `p` is inside convex polygon `poly` (either winding).
    pub(crate) fn inside(poly: &[(f64, f64)], p: (f64, f64)) -> bool {
        let sides: Vec<f64> = (0..poly.len())
            .map(|i| {
                let (a, b) = (poly[i], poly[(i + 1) % poly.len()]);
                (b.0 - a.0) * (p.1 - a.1) - (b.1 - a.1) * (p.0 - a.0)
            })
            .collect();
        sides.iter().all(|s| *s >= 0.0) || sides.iter().all(|s| *s <= 0.0)
    }

    /// The points the `m` and `l` operators of `ops` go to.
    pub(crate) fn path_points(ops: &str) -> Vec<(f64, f64)> {
        let words: Vec<&str> = ops.split_whitespace().collect();
        words.windows(3).filter(|w| matches!(w[2], "m" | "l")).map(|w| (w[0].parse().unwrap(), w[1].parse().unwrap())).collect()
    }

    /// A box wider than tall splits its tones on its own diagonal, and the two parts cover
    /// everything its edge reaches.
    #[test]
    fn a_wide_box_splits_its_tones_on_its_own_diagonal() {
        let [above, below] = tone_clips(Rect::new(0.0, 0.0, 200.0, 100.0), 20.0);
        // The diagonal from (200, 0) to (0, 100) is at y 10 where x is 180.
        assert!(inside(&above, (180.0, 5.0)) && !inside(&below, (180.0, 5.0)), "{above:?} {below:?}");
        assert!(inside(&below, (180.0, 15.0)) && !inside(&above, (180.0, 15.0)));
        for corner in [(-20.0, -20.0), (220.0, -20.0)] {
            assert!(inside(&above, corner), "{corner:?} {above:?}");
        }
        for corner in [(220.0, 120.0), (-20.0, 120.0)] {
            assert!(inside(&below, corner), "{corner:?} {below:?}");
        }
    }

    /// A rounded edge cut by a page break runs to the cut in every pass, so its end is square.
    #[test]
    fn a_cut_rounded_edge_runs_to_the_cut() {
        // Each stroke's path starts and ends at the cut, at y 742 on a 792pt page, once on each side.
        let runs_to_the_cut = |part: &Rounded, strokes: usize| {
            let ops = rounded(part, 792.0);
            let lines: Vec<&str> = ops.lines().collect();
            assert_eq!(lines.len(), strokes, "{ops}");
            for line in lines {
                let points = path_points(line.rsplit("W n").next().unwrap());
                let (first, last) = (points[0], points[points.len() - 1]);
                assert!((first.1 - 742.0).abs() < 1e-6 && (last.1 - 742.0).abs() < 1e-6, "{line}");
                let (left, right) = (first.0.min(last.0), first.0.max(last.0));
                assert!((0.0..10.0).contains(&left) && right > 90.0 && right <= 100.0, "{line}");
            }
        };
        let rect = Rect::new(0.0, 0.0, 100.0, 50.0);
        let mut part = Rounded {
            rect,
            radii: [10.0, 10.0, 0.0, 0.0],
            inverted: [false; 4],
            fill: None,
            edge: Some((2.0, [0.0; 3], Dash::Solid)),
            tones: Some(Tones { upper: [0.0; 3], lower: [1.0; 3], outer: ([0.0; 3], [0.0; 3]), frame: Rect::new(0.0, 0.0, 100.0, 100.0) }),
            open_top: false,
            open_bottom: true,
        };
        // Two passes, each in two tones.
        runs_to_the_cut(&part, 4);
        part.tones = None;
        runs_to_the_cut(&part, 1);
        part.open_bottom = false;
        part.open_top = true;
        part.rect = Rect::new(0.0, 50.0, 100.0, 50.0);
        runs_to_the_cut(&part, 1);
    }
}
