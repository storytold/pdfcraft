// Written for pdfcraft; no pdfcer counterpart.
//! A bound on how many elements `<use>` references expand an SVG to, checked before usvg builds
//! the tree: ten levels of ten uses each are a few hundred bytes of text and 10^10 nodes.

use std::collections::{HashMap, HashSet};

use craft_svg::tree::usvg::roxmltree::{Document, Node, NodeId};

use super::SvgImportError;

/// Most elements an import may expand to once `<use>` references are followed.
pub(super) const MAX_EXPANDED: u64 = 2_000_000;

/// Refuse `text` when following `<use>` references makes more than [`MAX_EXPANDED`] elements.
pub(super) fn check(text: &str) -> Result<(), SvgImportError> {
    let xml = Document::parse(text).map_err(|e| SvgImportError::Svg(e.to_string()))?;
    let ids: HashMap<&str, Node> = xml.descendants().filter(Node::is_element).filter_map(|n| n.attribute("id").map(|id| (id, n))).collect();
    let mut walk = Walk { ids, sizes: HashMap::new(), open: HashSet::new() };
    match walk.size(xml.root_element(), 0) {
        Some(n) if n <= MAX_EXPANDED => Ok(()),
        _ => Err(SvgImportError::Svg(format!("it expands to more than {MAX_EXPANDED} elements once `use` references are followed"))),
    }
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
        for child in node.children().filter(Node::is_element) {
            total = total.saturating_add(self.size(child, depth.saturating_add(1))?);
            if total > MAX_EXPANDED {
                return None;
            }
        }
        if node.tag_name().name() == "use" {
            let href = node.attributes().find(|a| a.name() == "href").map(|a| a.value());
            if let Some(target) = href.and_then(|h| h.strip_prefix('#')).and_then(|id| self.ids.get(id).copied()) {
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
