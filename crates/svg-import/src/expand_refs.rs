// Written for pdfcraft; no pdfcer counterpart.
//! The references other than `<use>` that usvg copies content for: markers once per path vertex,
//! and patterns, masks, clip paths and filters once per element that names them. Read from
//! attributes, `style` and `<style>` text; what cannot be tied to one element is over-counted.

use craft_svg::tree::usvg::roxmltree::Node;

/// A property that names another element with `url(#id)`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(super) enum Slot {
    MarkerStart,
    MarkerMid,
    MarkerEnd,
    Fill,
    Stroke,
    Mask,
    Clip,
    Filter,
}

impl Slot {
    /// The slots a child takes from its parent when it does not set them.
    pub(super) const INHERITED: [Slot; 5] = [Slot::MarkerStart, Slot::MarkerMid, Slot::MarkerEnd, Slot::Fill, Slot::Stroke];
    /// The slots only the element itself sets.
    pub(super) const OWN: [Slot; 3] = [Slot::Mask, Slot::Clip, Slot::Filter];
}

/// The slots a property name sets: the `marker` shorthand sets all three markers.
fn slots_of(property: &str) -> &'static [Slot] {
    match property.rsplit("*/").next().unwrap_or("").trim() {
        "marker-start" => &[Slot::MarkerStart],
        "marker-mid" => &[Slot::MarkerMid],
        "marker-end" => &[Slot::MarkerEnd],
        "marker" => &[Slot::MarkerStart, Slot::MarkerMid, Slot::MarkerEnd],
        "fill" => &[Slot::Fill],
        "stroke" => &[Slot::Stroke],
        "mask" => &[Slot::Mask],
        "clip-path" => &[Slot::Clip],
        "filter" => &[Slot::Filter],
        _ => &[],
    }
}

/// The id of the `url(#id)` at the start of `text`.
pub(super) fn url_id(text: &str) -> Option<&str> {
    let rest = text.split_once("url(")?.1.trim_start();
    let rest = rest.strip_prefix(['\'', '"']).unwrap_or(rest).strip_prefix('#')?;
    let end = rest.find([')', '\'', '"', ' ', '\t', '\r', '\n']).unwrap_or(rest.len());
    rest.get(..end).filter(|id| !id.is_empty())
}

/// Every id `value` names, as usvg reads a `filter` list; `[None]` when it names none.
fn url_ids(value: &str) -> Vec<Option<&str>> {
    let ids: Vec<Option<&str>> = value.match_indices("url(").filter_map(|(at, _)| value.get(at..)).map(url_id).collect();
    if ids.is_empty() { vec![None] } else { ids }
}

/// `property: value` split at the first colon outside a comment; the property without comments.
fn split_decl(decl: &str) -> Option<(String, &str)> {
    let mut property = String::new();
    let mut at = 0;
    while at < decl.len() {
        let rest = decl.get(at..)?;
        if let Some(after) = rest.strip_prefix("/*") {
            at = at.saturating_add(2).saturating_add(after.find("*/").map_or(after.len(), |e| e.saturating_add(2)));
        } else if rest.starts_with(':') {
            return Some((property, decl.get(at.saturating_add(1)..)?));
        } else {
            let c = rest.chars().next()?;
            property.push(c);
            at = at.saturating_add(c.len_utf8());
        }
    }
    None
}

/// What a node sets, from its attributes then its `style` (which wins in usvg, but both are kept
/// so that neither can hide the other): each slot with the id it names, or `None` for no reference.
pub(super) fn declared<'a>(node: Node<'a, '_>) -> Vec<(Slot, Option<&'a str>)> {
    let mut out = Vec::new();
    for attr in node.attributes() {
        if attr.name() == "style" {
            for decl in attr.value().split(';') {
                if let Some((property, value)) = split_decl(decl) {
                    for slot in slots_of(&property) {
                        out.extend(url_ids(value).into_iter().map(|id| (*slot, id)));
                    }
                }
            }
        } else if attr.namespace().is_none() {
            for slot in slots_of(attr.name()) {
                out.extend(url_ids(attr.value()).into_iter().map(|id| (*slot, id)));
            }
        }
    }
    out
}

/// Every `(slot, id)` a `<style>` element's text names, wherever its selector applies.
pub(super) fn stylesheet_refs<'a>(styles: impl Iterator<Item = &'a str>) -> Vec<(Slot, &'a str)> {
    let mut out = Vec::new();
    for css in styles {
        let mut from = 0;
        while let Some(at) = css.get(from..).and_then(|t| t.find("url(")) {
            let pos = from.saturating_add(at);
            let before = css.get(..pos).unwrap_or("");
            let start = before.rfind([';', '{', '}']).map_or(0, |i| i.saturating_add(1));
            if let Some((property, _)) = before.get(start..).and_then(split_decl)
                && let Some(id) = css.get(pos..).and_then(url_id)
            {
                out.extend(slots_of(&property).iter().map(|s| (*s, id)));
            }
            from = pos.saturating_add(4);
        }
    }
    out
}

/// The most path vertices `node` can draw a marker at: no shorter than the path data it came from.
pub(super) fn vertices(node: Node) -> Option<u64> {
    match node.tag_name().name() {
        "path" => Some(len(node, "d")),
        "polyline" | "polygon" => Some(len(node, "points")),
        "line" => Some(2),
        _ => None,
    }
}

fn len(node: Node, attr: &str) -> u64 {
    u64::try_from(node.attribute(attr).map_or(0, str::len)).unwrap_or(u64::MAX).max(2)
}

/// Whether usvg paints `node` with a fill or stroke of its own.
pub(super) fn paints(node: Node) -> bool {
    matches!(node.tag_name().name(), "path" | "rect" | "circle" | "ellipse" | "line" | "polyline" | "polygon" | "text")
}
