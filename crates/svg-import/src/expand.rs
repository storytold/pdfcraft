// Written for pdfcraft; no pdfcer counterpart.
//! A bound on how many elements `<use>` references expand an SVG to, checked before usvg builds
//! the tree: ten levels of ten uses each are a few hundred bytes of text and 10^10 nodes. It runs
//! after the bounded preflight, which is what limits entity expansion; DTDs are allowed here as
//! there, and its own XML node limit is a second guard, not the first.

use std::collections::{HashMap, HashSet};

use craft_svg::tree::usvg::roxmltree::{Document, Node, NodeId, ParsingOptions};

use super::SvgImportError;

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
    let mut walk = Walk { ids, sizes: HashMap::new(), open: HashSet::new() };
    match walk.size(xml.root_element(), 0) {
        Some(n) if n <= MAX_EXPANDED => Ok(()),
        _ => Err(SvgImportError::Svg(format!("it expands to more than {MAX_EXPANDED} elements once `use` references are followed"))),
    }
}

/// usvg reads only elements in the SVG namespace; a foreign element and what is inside it adds nothing.
fn in_svg(node: Node) -> bool {
    node.is_element() && node.tag_name().namespace() == Some(SVG_NS)
}

struct Walk<'a, 'i> {
    ids: HashMap<&'a str, Node<'a, 'i>>,
    sizes: HashMap<NodeId, u64>,
    open: HashSet<NodeId>,
}

impl<'a, 'i> Walk<'a, 'i> {
    /// Elements `node` expands to, or `None` once past the limit or too deeply nested to follow.
    fn size(&mut self, node: Node<'a, 'i>, depth: usize) -> Option<u64> {
        if depth > 512 {
            return None;
        }
        if let Some(done) = self.sizes.get(&node.id()) {
            return Some(*done);
        }
        if !self.open.insert(node.id()) {
            return Some(1);
        }
        let mut total: u64 = 1;
        for child in node.children().filter(|c| in_svg(*c)) {
            total = total.saturating_add(self.size(child, depth.saturating_add(1))?);
            if total > MAX_EXPANDED {
                return None;
            }
        }
        if node.tag_name().name() == "use" && in_svg(node) {
            // As usvg: the unprefixed `href` wins over `xlink:href`, whatever their order.
            let href_in = |ns: Option<&str>| node.attributes().find(|a| a.name() == "href" && a.namespace() == ns).map(|a| a.value());
            let href = href_in(None).or_else(|| href_in(Some(XLINK)));
            // The id as usvg reads it: only an ASCII space ends it, so a tab belongs to the id.
            let id = href.and_then(|h| svgtypes::IRI::from_str(h).ok());
            if let Some(target) = id.and_then(|iri| self.ids.get(iri.0).copied()) {
                total = total.saturating_add(self.size(target, depth.saturating_add(1))?);
            }
        }
        self.open.remove(&node.id());
        if total > MAX_EXPANDED {
            return None;
        }
        self.sizes.insert(node.id(), total);
        Some(total)
    }
}
