use super::build::{Build, CONFLICT, CONTROL, NewNodes, STRUCTURED, TOO_MANY, build_children, escape, fresh_datasets, skipped, xml_name};
use super::import::{ImportNode, serialize_nodes};
use super::values::Want;
use super::write::MAX_PACKET_WRITE;
use super::{DataPath, HashMap, MAX_NODES, XFA_DATA_NS};

/// What a rewrite of the datasets packet does.
#[derive(Clone, Copy)]
pub(super) enum Op<'a> {
    /// Put these values in (adding nodes as needed).
    Values(&'a [Want]),
    /// Take the node at this path out.
    Remove(&'a DataPath),
    /// Make these nodes the whole content of the `xfa:data` element (an import).
    ReplaceData(&'a [ImportNode]),
    /// Make the leaf at this path a picture: base64 text with its content type.
    Picture(&'a DataPath, &'a str, &'a str),
}

/// Where an element's start tag ends (the index of its `>`), skipping quoted attribute values.
pub(super) fn start_tag_end(src: &str, range: &std::ops::Range<usize>) -> Option<usize> {
    let bytes = src.as_bytes();
    let mut quote = None;
    for i in range.clone() {
        let b = *bytes.get(i)?;
        match (quote, b) {
            (Some(q), _) if b == q => quote = None,
            (Some(_), _) => {}
            (None, b'"' | b'\'') => quote = Some(b),
            (None, b'>') => return Some(i),
            _ => {}
        }
    }
    None
}

/// An element's qualified name as written.
pub(super) fn qname<'s>(src: &'s str, range: &std::ops::Range<usize>) -> Option<&'s str> {
    let rest = src.get(range.start.checked_add(1)?..range.end)?;
    let end = rest.find(|c: char| c.is_whitespace() || c == '/' || c == '>')?;
    rest.get(..end).filter(|n| !n.is_empty())
}

/// One change to the packet text: replace `start..end` with `text`.
struct Edit {
    start: usize,
    end: usize,
    text: String,
}

/// The edit that puts `inner` (markup) at the end of `node`'s content.
fn append_edit(src: &str, node: crate::xml::Node, inner: &str) -> Option<Edit> {
    let range = node.range();
    let tag_end = start_tag_end(src, &range)?;
    if tag_end.checked_add(1)? == range.end && src.get(..tag_end)?.ends_with('/') {
        // `<a/>` becomes `<a>inner</a>`.
        let name = qname(src, &range)?;
        return Some(Edit { start: tag_end.checked_sub(1)?, end: range.end, text: format!(">{inner}</{name}>") });
    }
    let close = range.start + src.get(range.clone())?.rfind("</")?;
    Some(Edit { start: close, end: close, text: inner.to_string() })
}

/// The edit that makes `text` (escaped) the whole content of the leaf `node`.
fn replace_edit(src: &str, node: crate::xml::Node, text: &str) -> Option<Edit> {
    let range = node.range();
    let tag_end = start_tag_end(src, &range)?;
    if tag_end.checked_add(1)? == range.end && src.get(..tag_end)?.ends_with('/') {
        let name = qname(src, &range)?;
        return Some(Edit { start: tag_end.checked_sub(1)?, end: range.end, text: format!(">{text}</{name}>") });
    }
    let close = range.start + src.get(range.clone())?.rfind("</")?;
    (close > tag_end).then(|| Edit { start: tag_end + 1, end: close, text: text.to_string() })
}

/// What merging the values into a packet's text came to.
enum Merged {
    /// The data already holds every value.
    Unchanged,
    Changed(String),
    /// The text could not be merged into (the reason is in the warnings).
    Failed,
}

/// Where a datasets packet sits: one packet of an array (`Packet`), or inside the whole XDP.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Within {
    Packet,
    Xdp,
}

pub(super) const WRAP_OPEN: &str = "<pdfcraft-wrap xmlns:xfa=\"http://www.xfa.org/schema/xfa-data/1.0/\" xmlns:xdp=\"http://ns.adobe.com/xdp/\">";

pub(super) const WRAP_CLOSE: &str = "</pdfcraft-wrap>";

/// Write `wants` into the data of the datasets packet in `text`, changing only what has to
/// change: values go into the data nodes they bind to, missing nodes are added, and everything
/// else (data no field binds to, other namespaces, attributes, comments, layout) stays as
/// written.
/// The prefix bound to the XFA data namespace where `n` is (`None`: unbound or the default
/// namespace, which attributes can't use).
fn xfa_prefix(n: crate::xml::Node) -> Option<String> {
    n.namespaces().find(|ns| ns.uri() == XFA_DATA_NS).and_then(|ns| ns.name()).filter(|p| !p.is_empty()).map(str::to_string)
}

fn merge(text: &str, within: Within, packet_root: Option<&str>, op: Op, warnings: &mut Vec<String>) -> Merged {
    let wants: &[Want] = match op {
        Op::Values(w) => w,
        Op::Remove(_) | Op::ReplaceData(_) | Op::Picture(..) => &[],
    };
    // Fresh data, where none exists yet (declared with the `xfa` prefix).
    let fresh_children = |warnings: &mut Vec<String>| match op {
        Op::ReplaceData(nodes) => serialize_nodes(nodes, "xfa"),
        _ => build_children(wants, warnings),
    };
    if crate::xml_nesting_depth(text) > crate::MAX_XML_DEPTH {
        warnings.push("The XFA data nests XML elements deeper than the reader accepts; the field values were not written to it".into());
        return Merged::Failed;
    }
    let opts = || crate::xml::ParsingOptions { allow_dtd: false, nodes_limit: MAX_NODES };
    // A packet of an array may use the prefixes the XDP envelope declares: read it inside
    // an element declaring the usual ones.
    let wrapped;
    let (src, shift, parsed) = match crate::xml::Document::parse_with_options(text, opts()) {
        Ok(d) => (text, 0, d),
        Err(first) => {
            wrapped = format!("{WRAP_OPEN}{text}{WRAP_CLOSE}");
            match (within, crate::xml::Document::parse_with_options(&wrapped, opts())) {
                (Within::Packet, Ok(d)) => (wrapped.as_str(), WRAP_OPEN.len(), d),
                _ => {
                    warnings.push(format!("The XFA data could not be read ({first}); the field values were not written to it"));
                    return Merged::Failed;
                }
            }
        }
    };
    let is = |n: &crate::xml::Node, name: &str| n.is_element() && n.tag_name().name() == name;
    let datasets = parsed
        .descendants()
        .find(|n| is(n, "datasets") && n.tag_name().namespace() == Some(XFA_DATA_NS))
        .or_else(|| parsed.descendants().find(|n| is(n, "datasets")));
    let mut edits = Vec::new();
    let mut data = None;
    match datasets {
        None if matches!(op, Op::Remove(_) | Op::Picture(..)) => return Merged::Unchanged,
        None if within == Within::Xdp => {
            let root = parsed.root_element();
            let children = fresh_children(warnings);
            match append_edit(src, root, &fresh_datasets(&children)) {
                Some(e) => edits.push(e),
                None => {
                    warnings.push("The XFA packets could not be extended with data; the field values were not written".into());
                    return Merged::Failed;
                }
            }
        }
        None => {
            warnings.push("The XFA datasets packet holds no datasets element; the field values were not written to it".into());
            return Merged::Failed;
        }
        Some(ds) => match ds.children().find(|n| is(n, "data")) {
            Some(d) => data = Some(d),
            None if matches!(op, Op::Remove(_) | Op::Picture(..)) => return Merged::Unchanged,
            None => {
                let prefix = qname(src, &ds.range()).and_then(|q| q.split_once(':')).map(|(p, _)| format!("{p}:")).unwrap_or_default();
                let children = fresh_children(warnings);
                let element = format!("<{prefix}data>{}</{prefix}data>", children);
                match append_edit(src, ds, &element) {
                    Some(e) => edits.push(e),
                    None => {
                        warnings.push("The XFA datasets could not be extended with data; the field values were not written".into());
                        return Merged::Failed;
                    }
                }
            }
        },
    }
    if let Some(data) = data {
        match op {
            Op::Values(w) => {
                let name = match within {
                    Within::Xdp => template_name(parsed.root_element()),
                    Within::Packet => packet_root,
                };
                let described = datasets
                    .is_some_and(|ds| ds.children().any(|n| n.tag_name().namespace() == Some(DD) && n.tag_name().name() == "dataDescription"));
                if within == Within::Xdp && name.is_none() && described && !warnings.iter().any(|w| w == NO_TEMPLATE_ROOT) {
                    warnings.push(NO_TEMPLATE_ROOT.into());
                }
                merge_values(src, data, datasets, name, w, &mut edits, warnings);
            }
            Op::ReplaceData(nodes) => {
                // Everything between the start and end tags; `<xfa:data/>` opens up. Written
                // with the prefix the packet binds to the data namespace.
                let prefix = xfa_prefix(data);
                let markup = serialize_nodes(nodes, prefix.as_deref().unwrap_or("xfa"));
                let range = data.range();
                match (start_tag_end(src, &range), qname(src, &range)) {
                    (Some(tag_end), Some(name)) if tag_end + 1 == range.end && src.get(..tag_end).is_some_and(|s| s.ends_with('/')) => {
                        edits.push(Edit { start: range.start, end: range.end, text: format!("<{name}>{markup}</{name}>") });
                    }
                    (Some(tag_end), _) => {
                        let close = src.get(range.clone()).and_then(|s| s.rfind("</")).map(|c| range.start + c);
                        match close {
                            Some(close) if tag_end < close => edits.push(Edit { start: tag_end + 1, end: close, text: markup }),
                            _ => {
                                warnings.push("The XFA data element could not be rewritten; the data was not imported".into());
                                return Merged::Failed;
                            }
                        }
                    }
                    _ => {
                        warnings.push("The XFA data element could not be rewritten; the data was not imported".into());
                        return Merged::Failed;
                    }
                }
            }
            Op::Picture(path, content_type, base64) => {
                let mut node = Some(data);
                for (name, idx) in path.iter() {
                    let want = xml_name(name);
                    node = node.and_then(|n| n.children().filter(|c| c.is_element() && c.tag_name().name() == want).nth(*idx));
                }
                let Some(n) = node else { return Merged::Unchanged };
                if n.children().any(|c| c.is_element()) {
                    // A data group, not a leaf: a picture would wipe what's under it.
                    skipped(warnings, STRUCTURED, &path.iter().map(|(n, i)| format!("{n}[{i}]")).collect::<Vec<_>>().join("."));
                    return Merged::Failed;
                }
                let name = qname(src, &n.range()).unwrap_or("value").to_string();
                let (ct, _) = escape(content_type);
                let attr = match xfa_prefix(n) {
                    Some(p) => format!("{p}:contentType=\"{ct}\""),
                    None => format!("xmlns:xfa=\"{XFA_DATA_NS}\" xfa:contentType=\"{ct}\""),
                };
                edits.push(Edit { start: n.range().start, end: n.range().end, text: format!("<{name} {attr}>{base64}</{name}>") });
            }
            Op::Remove(path) => {
                // The element at `path`, with the whitespace before it.
                let mut node = Some(data);
                for (name, idx) in path {
                    node = node.and_then(|n| n.children().filter(|c| c.is_element() && c.tag_name().name() == name).nth(*idx));
                }
                if let Some(n) = node {
                    let r = n.range();
                    let start = src.get(..r.start).map_or(r.start, |before| r.start - before.len() + before.trim_end().len());
                    edits.push(Edit { start, end: r.end, text: String::new() });
                }
            }
        }
    }
    if edits.is_empty() {
        return Merged::Unchanged;
    }
    // Apply from the end, so earlier positions stay valid; overlapping edits (two fields bound
    // to one node) keep the first.
    edits.sort_by_key(|e| (e.start, e.end));
    let mut kept: Vec<Edit> = Vec::with_capacity(edits.len());
    for e in edits {
        if kept.last().is_some_and(|k| e.start < k.end) {
            if kept.last().is_some_and(|k| k.text != e.text) && !warnings.iter().any(|w| w == CONFLICT) {
                warnings.push(CONFLICT.into());
            }
            continue;
        }
        kept.push(e);
    }
    let mut out = src.to_string();
    for e in kept.iter().rev() {
        if out.get(e.start..e.end).is_none() {
            warnings.push("The XFA data could not be updated; the field values were not written to it".into());
            return Merged::Failed;
        }
        out.replace_range(e.start..e.end, &e.text);
    }
    if shift > 0 {
        match out.get(shift..out.len().saturating_sub(WRAP_CLOSE.len())) {
            Some(inner) => out = inner.to_string(),
            None => return Merged::Failed,
        }
    }
    Merged::Changed(out)
}

/// Whether `node` is a multi-select choice list's data group: element children only, every one
/// a `value` holding text alone; or, with no children, an element marked `xfa:dataNode=
/// "dataGroup"`, as a group with no picks is written (XFA 3.3 p. 150).
fn is_value_group(node: crate::xml::Node) -> bool {
    let blank = node.children().filter(|c| c.is_text()).all(|c| c.text().is_some_and(|t| t.trim().is_empty()));
    let mut elements = node.children().filter(|c| c.is_element()).peekable();
    if elements.peek().is_none() {
        return blank && marked_data_group(node);
    }
    blank && elements.all(|c| c.tag_name().name() == "value" && !c.children().any(|g| g.is_element()))
}

/// Whether `node` carries `xfa:dataNode="dataGroup"`.
fn marked_data_group(node: crate::xml::Node) -> bool {
    node.attribute((XFA_DATA_NS, "dataNode")) == Some("dataGroup")
}

/// The edit that marks the data group `node` as one, so that emptied of its picks it still loads
/// as a group and not as a data value (XFA 3.3 p. 150): `xfa:dataNode="dataGroup"` added to its
/// start tag, with the namespace declared there when the packet has no prefix for it.
fn mark_data_group_edit(src: &str, node: crate::xml::Node) -> Option<Edit> {
    let range = node.range();
    let tag_end = start_tag_end(src, &range)?;
    // Before `/>` of an empty tag, else before `>`.
    let at = if src.get(..tag_end)?.ends_with('/') { tag_end.checked_sub(1)? } else { tag_end };
    let text = match node.lookup_prefix(XFA_DATA_NS) {
        Some(prefix) if !prefix.is_empty() => format!(" {prefix}:dataNode=\"dataGroup\""),
        _ => {
            // A prefix no namespace in scope is bound to, so declaring it rebinds nothing.
            let prefix = (0..16)
                .map(|i| if i == 0 { "pcxfa".to_string() } else { format!("pcxfa{i}") })
                .find(|p| node.lookup_namespace_uri(Some(p)).is_none())?;
            format!(" xmlns:{prefix}=\"{XFA_DATA_NS}\" {prefix}:dataNode=\"dataGroup\"")
        }
    };
    Some(Edit { start: at, end: at, text })
}

const DD: &str = "http://ns.adobe.com/data-description/";
const XSI: &str = "http://www.w3.org/2001/XMLSchema-instance";

/// Reported when a data description exists but the root subform that selects its default
/// record cannot be named.
pub(super) const NO_TEMPLATE_ROOT: &str = "The XFA template root could not be identified. Schema null rules were not applied.";

/// Refilling a null leaf never needs the schema that originally marked it.
fn refill_edit(src: &str, node: crate::xml::Node, escaped: &str) -> Option<Edit> {
    let range = node.range();
    let options = craft_xml::Options { strict: true, ..Default::default() };
    let craft_xml::Event::Start { name, attrs } = options.events(src.get(range.clone())?.as_bytes()).next().ok()?? else { return None };
    let mut xml = craft_xml::Writer::new();
    let mut tag = xml.tag(&name);
    for (key, value) in attrs {
        if let Some((prefix, "nil")) = key.split_once(':')
            && prefix != "xmlns"
            && node.lookup_namespace_uri(Some(prefix)) == Some(XSI)
        {
            continue;
        }
        tag = tag.attr(&key, value);
    }
    tag.open();
    xml.raw(escaped);
    Some(Edit { start: range.start, end: range.end, text: xml.finish() })
}

/// The default description belongs to the root subform even for page-area
/// fields whose data path starts with another record.
fn template_name(root: crate::xml::Node<'_>) -> Option<&str> {
    let template = match root.tag_name().name() {
        "template" => root,
        "xdp" => root.children().find(|n| n.is_element() && n.tag_name().name() == "template")?,
        _ => return None,
    };
    template.children().find(|n| n.is_element() && n.tag_name().name() == "subform")?.attribute("name")
}

pub(super) fn packet_template_name(xdp: &str) -> Option<String> {
    if crate::xml_nesting_depth(xdp) > crate::MAX_XML_DEPTH {
        return None;
    }
    let opts = crate::xml::ParsingOptions { allow_dtd: false, nodes_limit: MAX_NODES };
    let xml = crate::xml::Document::parse_with_options(xdp, opts).ok()?;
    template_name(xml.root_element()).map(str::to_owned)
}

/// Direct unqualified paths in the default description for each record. Ambiguous
/// siblings have no match. Index once, even when many rows use the same description.
type Description<'a> = HashMap<(crate::xml::NodeId, &'a str), Option<NullRule>>;

#[derive(Clone, Copy)]
struct NullRule {
    id: crate::xml::NodeId,
    use_xsi: Option<bool>,
}

fn descriptions(ds: crate::xml::Node<'_>) -> Description<'_> {
    let rule = |n: crate::xml::Node| NullRule { id: n.id(), use_xsi: n.attribute((DD, "nullType")).map(|t| t == "xsi") };
    let mut index = Description::new();
    for d in ds.children().filter(|n| n.tag_name().namespace() == Some(DD) && n.tag_name().name() == "dataDescription") {
        let Some(name) = d.attribute((DD, "name")).or_else(|| d.attribute("name")) else { continue };
        index.entry((ds.id(), name)).and_modify(|v| *v = None).or_insert(Some(rule(d)));
        for parent in d.descendants().filter(|n| n.is_element()) {
            for child in parent.children().filter(|n| n.is_element() && n.tag_name().namespace().is_none()) {
                index.entry((parent.id(), child.tag_name().name())).and_modify(|v| *v = None).or_insert(Some(rule(child)));
            }
        }
    }
    index
}

/// The edits that put `wants` into the `data` element.
fn merge_values(
    src: &str,
    data: crate::xml::Node,
    datasets: Option<crate::xml::Node>,
    template: Option<&str>,
    wants: &[Want],
    edits: &mut Vec<Edit>,
    warnings: &mut Vec<String>,
) {
    let rules = datasets.map(descriptions).unwrap_or_default();
    let default = datasets.and_then(|ds| rules.get(&(ds.id(), template?)).copied().flatten());
    // Element children by local name, per element visited (built once each).
    let mut index: HashMap<crate::xml::NodeId, HashMap<String, Vec<crate::xml::NodeId>>> = HashMap::new();
    let tree = data.document();
    // Nodes to add, per existing element they go into.
    let mut added: Vec<(crate::xml::NodeId, Build)> = Vec::new();
    let mut budget = NewNodes::new();
    for w in wants {
        let (escaped, dropped) = escape(&w.text);
        let mut node = data;
        let mut depth = 0;
        let mut have = 0;
        let mut schema = default;
        let mut use_xsi = schema.and_then(|n| n.use_xsi).unwrap_or(false);
        for (name, idx) in &w.path {
            let kids = index.entry(node.id()).or_insert_with(|| {
                let mut by: HashMap<String, Vec<crate::xml::NodeId>> = HashMap::new();
                for c in node.children().filter(|c| c.is_element()) {
                    by.entry(c.tag_name().name().to_string()).or_default().push(c.id());
                }
                by
            });
            let same = kids.get(name.as_str());
            match same.and_then(|v| v.get(*idx)).and_then(|id| tree.get_node(*id)) {
                Some(next) => {
                    schema =
                        schema.filter(|_| next.tag_name().namespace().is_none()).and_then(|n| rules.get(&(n.id, name.as_str())).copied().flatten());
                    use_xsi = schema.and_then(|n| n.use_xsi).unwrap_or(use_xsi);
                    node = next;
                    depth += 1;
                }
                None => {
                    have = same.map_or(0, Vec::len);
                    break;
                }
            }
        }
        if depth == w.path.len() {
            // The data node exists: give it the value, unless it already holds it. A node
            // only wanted to exist (a row instance) is left as it is.
            if w.ensure && w.text.is_empty() {
                continue;
            }
            let current: String = node.children().filter(|c| c.is_text()).filter_map(|c| c.text()).collect();
            // A multi-select choice list is bound to a data group of `value` elements, one per
            // pick, and its value is theirs joined by newlines (XFA 3.3 p. 198); a new pick
            // replaces them all, as in Acrobat (p. 199).
            if is_value_group(node) {
                // Every text segment of each `value`, as `current` reads a leaf (a comment may
                // split or lead it).
                let held: Vec<String> = node
                    .children()
                    .filter(|c| c.is_element())
                    .map(|c| c.children().filter(|t| t.is_text()).filter_map(|t| t.text()).collect())
                    .collect();
                // Pick by pick: one `value` holding a line break is not two picks.
                let wanted: Vec<&str> = w.text.split('\n').filter(|v| !v.is_empty()).collect();
                if held.iter().map(String::as_str).eq(wanted.iter().copied()) {
                    continue;
                }
                let inner: String = wanted.iter().map(|v| format!("<value>{}</value>", escape(v).0)).collect();
                // Emptied, the group keeps saying it is one (XFA 3.3 p. 150).
                let needs_mark = wanted.is_empty() && !marked_data_group(node);
                let mark = if needs_mark { mark_data_group_edit(src, node) } else { None };
                if needs_mark && mark.is_none() {
                    // No marker can be written (no free prefix): emptied, the group would load
                    // as a data value, so it keeps its picks and the skip is reported.
                    skipped(warnings, STRUCTURED, &w.som);
                    continue;
                }
                match replace_edit(src, node, &inner) {
                    Some(e) => {
                        edits.extend(mark);
                        edits.push(e);
                    }
                    None => skipped(warnings, STRUCTURED, &w.som),
                }
                if dropped {
                    skipped(warnings, CONTROL, &w.som);
                }
                continue;
            }
            if node.children().any(|c| c.is_element()) {
                let all: String = node.descendants().filter(|c| c.is_text()).filter_map(|c| c.text()).collect();
                // Ignore existing XML indentation, but not whitespace in the accepted value.
                // A skipped mismatch must warn: relayout would otherwise use stale data.
                if all.trim() != w.text {
                    skipped(warnings, STRUCTURED, &w.som);
                }
                continue;
            }
            if !w.text.is_empty() && node.attribute((XSI, "nil")).is_some() {
                match refill_edit(src, node, &escaped) {
                    Some(edit) => edits.push(edit),
                    None => skipped(warnings, STRUCTURED, &w.som),
                }
                if dropped {
                    skipped(warnings, CONTROL, &w.som);
                }
                continue;
            }
            if current == w.text {
                continue;
            }
            // An empty string alone is not null under dd:nullType="xsi". Only
            // rewrite a changed plain leaf. Metadata children preclude a null value.
            if schema.is_some() && use_xsi && node.attributes().all(|a| a.namespace() == Some(XSI) && a.name() == "nil") {
                // Both clears and replacements claim the same range, so sorting
                // edits by position keeps the first field's value on a conflict.
                let name = node.tag_name().name();
                let reset = if depth == 1 && data.lookup_namespace_uri(None).is_some() { " xmlns=\"\"" } else { "" };
                let text = if w.text.is_empty() {
                    format!("<{name}{reset} xmlns:xsi=\"{XSI}\" xsi:nil=\"true\"/>")
                } else {
                    format!("<{name}{reset}>{escaped}</{name}>")
                };
                edits.push(Edit { start: node.range().start, end: node.range().end, text });
                if dropped {
                    skipped(warnings, CONTROL, &w.som);
                }
                continue;
            }
            match replace_edit(src, node, &escaped) {
                Some(e) => edits.push(e),
                None => skipped(warnings, STRUCTURED, &w.som),
            }
        } else {
            // Missing: add the rest of the path below the deepest node that exists. An empty
            // value needs no node, unless the node itself is wanted (a new instance).
            if w.text.is_empty() && !w.ensure {
                continue;
            }
            let mut rest: DataPath = w.path.get(depth..).unwrap_or_default().to_vec();
            if let Some(first) = rest.first_mut() {
                first.1 = first.1.saturating_sub(have);
            }
            let pos = match added.iter().position(|(id, _)| *id == node.id()) {
                Some(p) => p,
                None => {
                    added.push((node.id(), Build::default()));
                    added.len() - 1
                }
            };
            let built = added.get_mut(pos).and_then(|(_, b)| b.at(&rest, &mut budget));
            match built {
                Some(b) => b.text = w.text.clone(),
                None => {
                    skipped(warnings, TOO_MANY, &w.som);
                    continue;
                }
            }
        }
        if dropped {
            skipped(warnings, CONTROL, &w.som);
        }
    }
    for (id, build) in added {
        let Some(node) = tree.get_node(id) else { continue };
        let mut inner = String::new();
        build.write_children(&mut inner);
        match append_edit(src, node, &inner) {
            Some(e) => edits.push(e),
            None => warnings.push("Some XFA data nodes could not be added; their field values were not written".into()),
        }
    }
}

/// Merge `ops` into `text` in order. `None`: nothing changed (or nothing could be merged).
pub(super) fn merge_all(
    text: &str,
    within: Within,
    packet_root: Option<&str>,
    ops: &[Op],
    warnings: &mut Vec<String>,
    removed: &mut Vec<DataPath>,
) -> Option<String> {
    merge_all_within(text, within, packet_root, ops, warnings, removed, MAX_MERGE_WORK)
}

/// Bytes of packet all the merges of one [`merge_all`] may read in all: each op parses and copies
/// the whole packet, so many ops over a large one cost their number times its size.
const MAX_MERGE_WORK: usize = 1 << 30;

fn merge_all_within(
    text: &str,
    within: Within,
    packet_root: Option<&str>,
    ops: &[Op],
    warnings: &mut Vec<String>,
    removed: &mut Vec<DataPath>,
    mut work: usize,
) -> Option<String> {
    let mut current: Option<String> = None;
    for op in ops {
        let size = current.as_deref().unwrap_or(text).len();
        match work.checked_sub(size) {
            Some(left) => work = left,
            None => {
                // What merged so far stays, as for a merge that fails; the rest is not tried.
                warnings.push("Some XFA data changes were not written: the datasets are too large for this many edits".into());
                break;
            }
        }
        match merge(current.as_deref().unwrap_or(text), within, packet_root, *op, warnings) {
            Merged::Changed(t) => {
                if let Op::Remove(path) = *op {
                    removed.push(path.clone());
                }
                current = Some(t);
            }
            Merged::Unchanged => {}
            // Later steps still apply to what merged so far; the reason is in the warnings.
            Merged::Failed => {}
        }
    }
    current
}

/// Is `text` a packet the reader will take back (well-formed, within size)? A rewrite that
/// isn't is not written: better the old data than an unreadable packet.
pub(super) fn readable(text: &str, within: Within, warnings: &mut Vec<String>) -> bool {
    if text.len() > MAX_PACKET_WRITE {
        warnings.push(format!("The XFA data would be larger than {} MB; it was not written", MAX_PACKET_WRITE >> 20));
        return false;
    }
    let opts = || crate::xml::ParsingOptions { allow_dtd: false, nodes_limit: MAX_NODES };
    let ok = crate::xml::Document::parse_with_options(text, opts()).is_ok()
        || (within == Within::Packet && crate::xml::Document::parse_with_options(&format!("{WRAP_OPEN}{text}{WRAP_CLOSE}"), opts()).is_ok());
    if !ok {
        warnings.push("The XFA data would not be well-formed XML after this change; it was not written".into());
    }
    ok
}

#[cfg(test)]
mod work_tests {
    use super::*;

    /// Each op reads the whole packet, so the ops of one call are bounded by the bytes they read in
    /// all: past it the earlier ones stay applied and a warning says the rest were not written.
    #[test]
    fn many_ops_over_a_packet_stop_at_the_work_budget() {
        let text = fresh_datasets("<a>1</a><b>2</b><c>3</c>");
        let text = text.as_str();
        let paths: Vec<DataPath> = ["a", "b", "c"].iter().map(|n| vec![((*n).to_string(), 0)]).collect();
        let ops: Vec<Op> = paths.iter().map(Op::Remove).collect();
        let (mut warnings, mut removed) = (Vec::new(), Vec::new());
        let all = merge_all_within(text, Within::Packet, None, &ops, &mut warnings, &mut removed, 10 * text.len());
        assert_eq!(removed.len(), 3, "{warnings:?}");
        assert!(all.is_some_and(|t| !t.contains("<a>") && !t.contains("<c>")));
        let (mut warnings, mut removed) = (Vec::new(), Vec::new());
        let cut = merge_all_within(text, Within::Packet, None, &ops, &mut warnings, &mut removed, 2 * text.len());
        assert_eq!(removed.len(), 2, "the first two removals stay applied: {warnings:?}");
        assert!(
            cut.is_some_and(|t| !t.contains("<a>") && !t.contains("<b>") && t.contains("<c>3</c>")),
            "the packet keeps what the last op would have removed"
        );
        assert!(warnings.iter().any(|w| w.contains("too large for this many edits")), "{warnings:?}");
    }
}
