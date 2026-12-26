// Written for pdfcraft; no pdfcer counterpart.
//! A bound on how many elements references expand an SVG to, checked before usvg builds the tree:
//! ten levels of ten uses, or of markers drawn at a dozen vertices each, are a few hundred bytes
//! of text and 10^10 nodes. Besides `<use>`, markers, patterns, masks, clip paths and filters are
//! copied per use (see `expand_refs`), and usvg walks a `<use>` target's whole XML subtree. It runs
//! after the bounded preflight, which is what limits entity expansion; DTDs are allowed here as
//! there, and its own XML node limit is a second guard, not the first.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use craft_svg::tree::usvg::roxmltree::{Document, Node, NodeId, ParsingOptions};

use super::SvgImportError;
use super::expand_refs::{self as refs, Slot};

const XLINK: &str = "http://www.w3.org/1999/xlink";
const SVG_NS: &str = "http://www.w3.org/2000/svg";

/// Most elements an import may expand to once `<use>` references are followed.
pub(super) const MAX_EXPANDED: u64 = 2_000_000;

/// Refuse `text` when following `<use>` references makes more than [`MAX_EXPANDED`] elements, or
/// when the XML itself has more than `xml_nodes` nodes (so the tree is never built past that).
pub(super) fn check(text: &str, xml_nodes: u32) -> Result<(), SvgImportError> {
    let options = ParsingOptions { allow_dtd: true, nodes_limit: xml_nodes, ..ParsingOptions::default() };
    let xml = Document::parse_with_options(text, options).map_err(|e| SvgImportError::Svg(e.to_string()))?;
    // The first element with an id is the one a reference finds, as in usvg.
    let mut ids: HashMap<&str, Node> = HashMap::new();
    for node in xml.descendants().filter(Node::is_element) {
        if let Some(id) = node.attribute("id") {
            ids.entry(id).or_insert(node);
        }
    }
    let css = refs::stylesheet_refs(xml.descendants().filter(|n| in_svg(*n) && n.tag_name().name() == "style").map(style_text));
    let mut walk = Walk { ids, sizes: HashMap::new(), open: HashSet::new(), raw: HashMap::new(), eff: HashMap::new(), css: Costs::default() };
    walk.css = walk.css_costs(&css);
    match walk.size(xml.root_element(), 0) {
        Some(Sz { n, .. }) if n <= MAX_EXPANDED => Ok(()),
        _ => Err(SvgImportError::Svg(format!("it expands to more than {MAX_EXPANDED} elements once `use` references are followed"))),
    }
}

/// usvg reads elements with no namespace or in the SVG namespace; a foreign element and what is
/// inside it adds nothing.
fn in_svg(node: Node) -> bool {
    node.is_element() && matches!(node.tag_name().namespace(), None | Some(SVG_NS))
}

/// The text of a `<style>` element.
fn style_text<'a>(node: Node<'a, '_>) -> &'a str {
    node.children().find(Node::is_text).and_then(|t| t.text()).unwrap_or("")
}

/// What a subtree expands to: elements, and an upper bound on the path vertices it draws.
#[derive(Clone, Copy, Default)]
struct Sz {
    n: u64,
    v: u64,
}

/// The per-element cost of every `<style>` reference, which could apply to any element.
#[derive(Default)]
struct Costs {
    start_end: u64,
    mid: u64,
    paint: u64,
    once: u64,
}

/// The references an element inherits: one list of ids per [`Slot::INHERITED`].
type Inherited<'a> = Rc<[Vec<&'a str>; 5]>;

struct Walk<'a, 'i> {
    ids: HashMap<&'a str, Node<'a, 'i>>,
    sizes: HashMap<NodeId, Sz>,
    open: HashSet<NodeId>,
    raw: HashMap<NodeId, u64>,
    eff: HashMap<NodeId, Inherited<'a>>,
    css: Costs,
}

impl<'a, 'i> Walk<'a, 'i> {
    fn css_costs(&mut self, css: &[(Slot, &'a str)]) -> Costs {
        // The cascade gives an element one winner per property, so each slot costs its largest target.
        let mut most: HashMap<Slot, u64> = HashMap::new();
        for (slot, id) in css {
            let Some(target) = self.ids.get(id).copied().filter(|t| !is_gradient(*t)) else { continue };
            let n = self.size(target, 0).map_or(u64::MAX, |s| s.n);
            let top = most.entry(*slot).or_insert(0);
            *top = (*top).max(n);
        }
        let of = |slots: &[Slot]| slots.iter().fold(0u64, |sum, s| sum.saturating_add(most.get(s).copied().unwrap_or(0)));
        Costs {
            start_end: of(&[Slot::MarkerStart, Slot::MarkerEnd]),
            mid: of(&[Slot::MarkerMid]),
            paint: of(&[Slot::Fill, Slot::Stroke]),
            once: of(&[Slot::Mask, Slot::Clip, Slot::Filter]),
        }
    }

    /// Every XML node under `node`, which usvg scans for each `<use>` that names it.
    fn raw_count(&mut self, node: Node<'a, 'i>) -> u64 {
        *self.raw.entry(node.id()).or_insert_with(|| u64::try_from(node.descendants().count()).unwrap_or(u64::MAX))
    }

    /// The references `node` inherits or sets for each inherited slot, from its ancestors down.
    fn inherited(&mut self, node: Node<'a, 'i>) -> Inherited<'a> {
        if let Some(done) = self.eff.get(&node.id()) {
            return Rc::clone(done);
        }
        let mut chain = vec![node];
        let mut cur = node;
        while let Some(parent) = cur.parent_element() {
            if self.eff.contains_key(&parent.id()) {
                break;
            }
            chain.push(parent);
            cur = parent;
        }
        let mut current: Inherited<'a> = cur.parent_element().and_then(|p| self.eff.get(&p.id()).cloned()).unwrap_or_default();
        for n in chain.into_iter().rev() {
            let decl = refs::declared(n);
            if decl.iter().any(|(s, _)| Slot::INHERITED.contains(s)) {
                let mut next: [Vec<&'a str>; 5] = Default::default();
                for (i, slot) in Slot::INHERITED.iter().enumerate() {
                    let set: Vec<&'a str> = decl.iter().filter(|(s, _)| s == slot).filter_map(|(_, id)| *id).collect();
                    let declared = decl.iter().any(|(s, _)| s == slot);
                    if let Some(out) = next.get_mut(i) {
                        *out = if declared { set } else { current.get(i).cloned().unwrap_or_default() };
                    }
                }
                current = Rc::new(next);
            }
            self.eff.insert(n.id(), Rc::clone(&current));
        }
        current
    }

    /// The elements a reference to `id` adds, `times` over.
    fn ref_cost(&mut self, id: &str, times: u64, depth: usize) -> Option<u64> {
        let Some(target) = self.ids.get(id).copied().filter(|t| !is_gradient(*t)) else { return Some(0) };
        Some(self.size(target, depth.saturating_add(1))?.n.saturating_mul(times))
    }

    /// Elements the markers, paints, masks, clips and filters `node` names are copied to.
    fn reference_cost(&mut self, node: Node<'a, 'i>, depth: usize) -> Option<u64> {
        let inherited = self.inherited(node);
        let marker_v = refs::vertices(node);
        let mut total: u64 = 0;
        for (i, slot) in Slot::INHERITED.iter().enumerate() {
            let times = match slot {
                Slot::MarkerStart | Slot::MarkerEnd if marker_v.is_some() => 1,
                Slot::MarkerMid if marker_v.is_some() => marker_v.unwrap_or(0),
                Slot::Fill | Slot::Stroke if refs::paints(node) => 1,
                _ => continue,
            };
            for id in inherited.get(i).into_iter().flatten() {
                total = total.saturating_add(self.ref_cost(id, times, depth)?);
            }
        }
        for (slot, id) in refs::declared(node) {
            if let (Some(id), true) = (id, Slot::OWN.contains(&slot)) {
                total = total.saturating_add(self.ref_cost(id, 1, depth)?);
            }
        }
        let c = &self.css;
        let styled = if marker_v.is_some() { c.start_end.saturating_add(c.mid.saturating_mul(marker_v.unwrap_or(0))) } else { 0 };
        let painted = if refs::paints(node) { c.paint } else { 0 };
        total = total.saturating_add(styled).saturating_add(painted).saturating_add(c.once);
        Some(total)
    }

    /// What `node` expands to, or `None` once past the limit or too deeply nested to follow.
    fn size(&mut self, node: Node<'a, 'i>, depth: usize) -> Option<Sz> {
        if depth > 512 {
            return None;
        }
        if let Some(done) = self.sizes.get(&node.id()) {
            return Some(*done);
        }
        if !self.open.insert(node.id()) {
            return Some(Sz { n: 1, v: 0 });
        }
        let mut total = Sz { n: 1, v: refs::vertices(node).unwrap_or(0) };
        for child in node.children().filter(|c| in_svg(*c)) {
            let s = self.size(child, depth.saturating_add(1))?;
            total = Sz { n: total.n.saturating_add(s.n), v: total.v.saturating_add(s.v) };
            if total.n > MAX_EXPANDED {
                return None;
            }
        }
        total.n = total.n.saturating_add(self.reference_cost(node, depth)?);
        if matches!(node.tag_name().name(), "use" | "feImage") && in_svg(node) {
            total = self.add_use(node, total, depth)?;
        }
        self.open.remove(&node.id());
        if total.n > MAX_EXPANDED {
            return None;
        }
        self.sizes.insert(node.id(), total);
        Some(total)
    }

    /// `total` plus what the `<use>` at `node` pulls in: its target, usvg's scan of the target's
    /// XML, and the markers and paints the use hands down to the target's shapes.
    fn add_use(&mut self, node: Node<'a, 'i>, mut total: Sz, depth: usize) -> Option<Sz> {
        // As usvg: the unprefixed `href` wins over `xlink:href`, whatever their order.
        let href_in = |ns: Option<&str>| node.attributes().find(|a| a.name() == "href" && a.namespace() == ns).map(|a| a.value());
        let href = href_in(None).or_else(|| href_in(Some(XLINK)));
        // The id as usvg reads it: only an ASCII space ends it, so a tab belongs to the id.
        let id = href.and_then(|h| svgtypes::IRI::from_str(h).ok());
        let Some(target) = id.and_then(|iri| self.ids.get(iri.0).copied()) else { return Some(total) };
        let t = self.size(target, depth.saturating_add(1))?;
        let scan = self.raw_count(target);
        total.n = total.n.saturating_add(t.n).saturating_add(scan);
        total.v = total.v.saturating_add(t.v);
        let inherited = self.inherited(node);
        for (i, slot) in Slot::INHERITED.iter().enumerate() {
            let times = match slot {
                Slot::MarkerStart | Slot::MarkerEnd => 1,
                Slot::MarkerMid => t.v,
                Slot::Fill | Slot::Stroke => t.n,
                _ => 0,
            };
            for id in inherited.get(i).into_iter().flatten() {
                total.n = total.n.saturating_add(self.ref_cost(id, times, depth)?);
            }
        }
        Some(total)
    }
}

/// A gradient is shared by every shape that paints with it; only patterns are copied per use.
fn is_gradient(node: Node<'_, '_>) -> bool {
    matches!(node.tag_name().name(), "linearGradient" | "radialGradient")
}
