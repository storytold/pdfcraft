use super::{Dict, Object, PartOpacity, Rgb, Stream, color, dash, dash_pattern, ext_gstate, form, n, normalised_rect, part_opacity, rg_stroke};

/// The shortest dash pattern a link's border repeats, in points. A shorter one looks solid and
/// takes a page of links seconds to stroke, so it is drawn solid.
const SHORTEST_DASH_PATTERN: f64 = 0.1;

/// The share of the shorter side of `/Rect` from which a border is drawn as a thin line instead.
/// A link's box is about as high as its line of text, so a wider border would run over the letters.
const THICK_BORDER: f64 = 0.25;

/// The entries of `link` that its border is drawn from, and its `/AP`. The others are left out so
/// that following what a link opens takes nothing from the budget for values given by reference.
pub(crate) fn border_entries(link: &Dict) -> Dict {
    const KEYS: [&[u8]; 7] = [b"Subtype", b"Rect", b"AP", b"C", b"CA", b"BS", b"Border"];
    KEYS.into_iter().filter_map(|key| Some((key.to_vec(), link.get(key)?.clone()))).collect()
}

/// The display appearance of a link whose file states a visible border: its rectangle, or its
/// bottom edge for an underlined one, just inside `/Rect`. `None` for any other annotation, a link
/// that states no border or a transparent one, and a `/Rect` with no area.
///
/// `layer`, the link's `/OC` as written, goes on the drawing too: the renderer reads it there.
/// For display only ([`crate::with_missing_appearances`]): [`super::build`] declines links, so no
/// edit writes this drawing into the file.
pub(crate) fn display_link(d: &Dict, layer: Option<&Object>) -> Option<Stream> {
    if d.name(b"Subtype") != Some(b"Link") {
        return None;
    }
    let rect = normalised_rect(d).filter(has_area)?;
    let stroke = border_color(d)?;
    let width = readable_width(stated_width(d)?, rect);
    let opacity = part_opacity(d).line;
    let mut resources = Dict::new();
    let mut content = String::new();
    if let Some(gs) = ext_gstate(PartOpacity { line: opacity, fill: opacity, text: opacity }, false) {
        resources.set(b"ExtGState".to_vec(), Object::Dict(gs));
        content.push_str("/GS0 gs\n");
    }
    content.push_str(&format!("{}{} w\n{}{}", rg_stroke(stroke), n(width), visible_dash(d), border_path(d, rect, width)));
    let mut drawing = form(rect, content.as_bytes(), resources);
    if let Some(layer) = layer {
        drawing.dict.set(b"OC".to_vec(), layer.clone());
    }
    Some(drawing)
}

fn has_area(rect: &[f64; 4]) -> bool {
    let (w, h) = (rect[2] - rect[0], rect[3] - rect[1]);
    w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0
}

/// The border's colour: black without a `/C`, `None` (nothing to draw) for an empty one, which
/// ISO 32000-2 Table 166 makes transparent, and for one that can't be read.
fn border_color(d: &Dict) -> Option<Rgb> {
    if d.contains(b"C") { color(d, b"C")? } else { Some([0.0; 3]) }
}

/// The border width the file states: `/BS /W` (1 when left out, Table 168) or, without a `/BS`,
/// the third number of `/Border`. `None` for 0, for one that can't be read, and when the link has
/// neither entry: the default is then a 1 pt border, but many files leave it out for none.
fn stated_width(d: &Dict) -> Option<f64> {
    let width = match d.get(b"BS").and_then(Object::as_dict) {
        Some(bs) => bs.get(b"W").map_or(Some(1.0), Object::as_f64),
        None => d.get(b"Border").and_then(Object::as_array).and_then(|b| b.get(2)).and_then(Object::as_f64),
    };
    width.filter(|w| w.is_finite() && *w > 0.0)
}

/// `width`, or a thin line where a border that wide would run over the text in `rect`
/// (`/Border [0 0 112]` around one line).
fn readable_width(width: f64, rect: [f64; 4]) -> f64 {
    let side = (rect[2] - rect[0]).min(rect[3] - rect[1]);
    if width < side * THICK_BORDER { width } else { (side * THICK_BORDER).min(1.0) }
}

fn visible_dash(d: &Dict) -> String {
    let repeats = dash_pattern(d).is_some_and(|p| p.iter().sum::<f64>() >= SHORTEST_DASH_PATTERN);
    if repeats { dash(d) } else { String::new() }
}

/// The stroked path of a border `width` wide, kept inside `rect`. Beveled and inset borders are
/// drawn as plain rectangles, as the other annotations' are.
fn border_path(d: &Dict, rect: [f64; 4], width: f64) -> String {
    let [x0, y0, x1, y1] = rect;
    let half = width / 2.0;
    let underlined = d.get(b"BS").and_then(Object::as_dict).is_some_and(|bs| bs.name(b"S") == Some(b"U"));
    if underlined {
        return format!("{} {} m {} {} l S\n", n(x0), n(y0 + half), n(x1), n(y0 + half));
    }
    format!("{} {} {} {} re S\n", n(x0 + half), n(y0 + half), n(x1 - x0 - width), n(y1 - y0 - width))
}
