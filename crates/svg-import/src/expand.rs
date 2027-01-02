// Written for pdfcraft; no pdfcer counterpart.
//! A bound on what references expand an SVG to, checked before usvg builds the tree: ten levels
//! of ten uses, or of markers drawn at a dozen vertices each, are a few hundred bytes of text and
//! 10^10 nodes. usvg has no limit of its own there and offers no hook to add one.
//!
//! One memoised walk of the XML gives every subtree a cost that is never less than what usvg
//! builds from it (see `expand_refs` for what is read). What the walk cannot bound, a reference
//! that leads back to itself above all, is refused. It runs after the bounded preflight, which is
//! what limits entity expansion; DTDs are allowed here as there.

use std::collections::HashMap;

use craft_svg::tree::usvg::roxmltree::{Document, Node, NodeId, ParsingOptions};

use super::SvgImportError;
use super::expand_refs::{self as refs, Facts, Times};

/// Most an import may cost once references are followed: an element is 1, sixteen vertices are 1.
pub(super) const MAX_EXPANDED: u64 = 2_000_000;
/// Most elements and references inside one another. The preflight holds real nesting well below.
const MAX_NESTED: usize = 200;
/// Most inherited references looked at for the targets of others.
const MAX_INHERITED: usize = 20_000_000;

type Checked<T> = Result<T, SvgImportError>;

fn refused(why: &str) -> SvgImportError {
    SvgImportError::Svg(why.to_string())
}

fn endless() -> SvgImportError {
    refused("it expands without end: an element refers back to itself")
}

fn too_deep() -> SvgImportError {
    refused("it expands to elements nested too deeply")
}

fn too_much() -> SvgImportError {
    SvgImportError::Svg(format!("it expands to more than {MAX_EXPANDED} elements once references are followed"))
}

/// Refuse `text` when following its references could cost more than [`MAX_EXPANDED`], or when the
/// XML itself has more than `xml_nodes` nodes (so the tree is never built past that).
pub(super) fn check(text: &str, xml_nodes: u32) -> Checked<()> {
    scan(text, xml_nodes).0
}

/// [`check`], and how many times the walk asked for the size of an element: the work it took,
/// which stays near the number of elements however much they expand to.
pub(super) fn scan(text: &str, xml_nodes: u32) -> (Checked<()>, u64) {
    let options = ParsingOptions { allow_dtd: true, nodes_limit: xml_nodes, ..ParsingOptions::default() };
    let xml = match Document::parse_with_options(text, options) {
        Ok(xml) => xml,
        Err(e) => return (Err(SvgImportError::Svg(e.to_string())), 0),
    };
    let facts = match refs::read(&xml) {
        Ok(facts) => facts,
        Err(why) => return (Err(refused(why)), 0),
    };
    let mut walk = Walk {
        xml: &xml,
        facts: &facts,
        sizes: HashMap::new(),
        targets: HashMap::new(),
        prices: HashMap::new(),
        paint: None,
        inherited: 0,
        asked: 0,
    };
    let done = walk.all(&xml);
    (done, walk.asked)
}

/// What a subtree expands to.
#[derive(Clone, Copy, Default)]
struct Size {
    cost: u64,
    shapes: u64,
    verts: u64,
}

impl Size {
    fn plus(self, other: Self) -> Self {
        Self {
            cost: self.cost.saturating_add(other.cost),
            shapes: self.shapes.saturating_add(other.shapes),
            verts: self.verts.saturating_add(other.verts),
        }
    }

    fn charge(&mut self, times: u64, cost: u64) -> Checked<()> {
        self.cost = self.cost.saturating_add(times.saturating_mul(cost));
        if self.cost > MAX_EXPANDED { Err(too_much()) } else { Ok(()) }
    }
}

struct Walk<'x, 'a, 'i> {
    xml: &'a Document<'i>,
    facts: &'x Facts<'a>,
    /// `None` while the element is being sized: meeting it again is a loop.
    sizes: HashMap<NodeId, Option<Size>>,
    targets: HashMap<&'a str, Size>,
    /// The cost of drawing the element with an id as a marker, mask, paint and so on; `None`
    /// while it is being worked out, as in `sizes`.
    prices: HashMap<&'a str, Option<u64>>,
    /// The dearest paint a marker's shapes can take from their host; `None` until it is known.
    paint: Option<u64>,
    inherited: usize,
    asked: u64,
}

impl<'a, 'i> Walk<'_, 'a, 'i> {
    fn all(&mut self, xml: &'a Document<'i>) -> Checked<()> {
        let facts = self.facts;
        let mut paint = 0;
        if facts.context {
            for (_, id) in facts.own.values().flat_map(|own| &own.refs).filter(|r| r.0 == Times::Paint) {
                paint = paint.max(self.price(id, 0)?);
            }
        }
        self.paint = Some(paint);
        self.size(xml.root_element(), 0).map(|_| ())
    }

    /// The size of `node` with all it refers to. The root's size includes every element's, so one
    /// that is too large is an error at once and never a number to go on with.
    fn size(&mut self, node: Node<'a, 'i>, nested: usize) -> Checked<Size> {
        self.asked = self.asked.saturating_add(1);
        match self.sizes.get(&node.id()) {
            Some(Some(size)) => return Ok(*size),
            Some(None) => return Err(endless()),
            None if nested > MAX_NESTED => return Err(too_deep()),
            None => {}
        }
        let facts = self.facts;
        let Some(own) = facts.own.get(&node.id()) else { return Ok(Size::default()) };
        if !refs::in_svg(node) {
            // usvg passes over a foreign element and all inside it.
            let cost = node.descendants().fold(0u64, |n, _| n.saturating_add(1));
            return Ok(Size { cost, ..Size::default() });
        }
        self.sizes.insert(node.id(), None);
        let mut size = Size { cost: own.cost, shapes: own.shapes, verts: own.verts };
        size.charge(1, own.verts / 16)?;
        for child in node.children().filter(Node::is_element) {
            size = size.plus(self.size(child, nested + 1)?);
            size.charge(0, 0)?;
        }
        for id in &own.hrefs {
            if node.tag_name().name() == "use" {
                size = size.plus(self.target(id, nested + 1)?);
                size.charge(0, 0)?;
            } else {
                size.charge(1, self.price(id, nested + 1)?)?;
            }
        }
        size.charge(size.shapes, own.long)?;
        self.apply(node, &mut size, true, nested + 1)?;
        self.sizes.insert(node.id(), Some(size));
        Ok(size)
    }

    /// Charge `size` for the references `node` puts on the shapes in it, and with `once` for those
    /// it has for itself.
    fn apply(&mut self, node: Node<'a, 'i>, size: &mut Size, once: bool, nested: usize) -> Checked<()> {
        let facts = self.facts;
        let Some(own) = facts.own.get(&node.id()) else { return Ok(()) };
        for (kind, id) in &own.refs {
            let times = match kind {
                Times::Once => u64::from(once),
                Times::Paint | Times::End => size.shapes,
                Times::Vertex => size.verts,
            };
            if times == 0 {
                continue;
            }
            let mut price = self.price(id, nested)?;
            if facts.context && matches!(kind, Times::End | Times::Vertex) {
                let Some(paint) = self.paint else { return Err(refused("it expands without a bound: a pattern draws markers with context paint")) };
                price = price.saturating_add(self.target(id, nested)?.shapes.saturating_mul(paint));
            }
            size.charge(times, price)?;
        }
        Ok(())
    }

    /// The largest size of the elements with this id: which one usvg finds depends on what it
    /// has copied by then.
    fn target(&mut self, id: &'a str, nested: usize) -> Checked<Size> {
        if let Some(size) = self.targets.get(id) {
            return Ok(*size);
        }
        let facts = self.facts;
        let mut most = Size::default();
        for node in facts.by_id.get(id).into_iter().flatten().filter_map(|n| self.xml.get_node(*n)) {
            let size = self.size(node, nested)?;
            most = Size { cost: most.cost.max(size.cost), shapes: most.shapes.max(size.shapes), verts: most.verts.max(size.verts) };
        }
        self.targets.insert(id, most);
        Ok(most)
    }

    /// The cost of building the element with this id where something refers to it. Its shapes
    /// inherit from where it stands, not from what refers to it.
    fn price(&mut self, id: &'a str, nested: usize) -> Checked<u64> {
        match self.prices.get(id) {
            Some(Some(price)) => return Ok(*price),
            Some(None) => return Err(endless()),
            None if nested > MAX_NESTED => return Err(too_deep()),
            None => {}
        }
        self.prices.insert(id, None);
        let facts = self.facts;
        let mut most = 1;
        for node in facts.by_id.get(id).into_iter().flatten().filter_map(|n| self.xml.get_node(*n)) {
            let mut size = self.size(node, nested)?;
            if matches!(node.tag_name().name(), "linearGradient" | "radialGradient") {
                // Only the stops are copied, a few bytes each.
                size.cost /= 8;
            }
            let drawn = size.shapes > 0;
            for above in node.ancestors().skip(1).filter(|_| drawn) {
                let Some(own) = facts.own.get(&above.id()) else { continue };
                self.inherited = self.inherited.saturating_add(own.refs.len());
                if self.inherited > MAX_INHERITED {
                    return Err(too_much());
                }
                size.charge(size.shapes, own.long)?;
                self.apply(above, &mut size, false, nested + 1)?;
            }
            most = most.max(size.cost.saturating_add(1));
        }
        self.prices.insert(id, Some(most));
        Ok(most)
    }
}
