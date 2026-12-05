//! The form's data as XML for scripts: `saveXML` on the datasets, the data and the record, and
//! `loadXML` on the data (XFA 3.3 p. 149, "Updating the XFA Data DOM for Changes Made to the XML
//! Data DOM (Append Loading)"; p. 424, Example 12.7, for what `saveXML` writes).
//!
//! The caller hands the script the datasets packet's text ([`super::XfaEvent::datasets`]). It is
//! read when a script first asks for it, and a `loadXML` changes this copy, so a later
//! `saveXML` in the same script sees the loaded data. The change itself goes back to the caller
//! as [`XfaEffect::LoadData`], which holds the whole new data element.

use std::sync::Arc;

use boa_engine::{Context, JsResult, JsValue, NativeFunction};
use craft_xml::{El, Limits, Node, Options};

use super::host::host;
use super::model::{XfaEffect, payload};
use super::props::general_error;
use crate::{arg, function, s, text};

/// The XFA data namespace (XFA 3.3 p. 150).
pub(crate) const XFA_DATA_NS: &str = "http://www.xfa.org/schema/xfa-data/1.0/";
/// Longest XML a script loads, and longest datasets packet read: as long as a data file Import
/// Data takes.
pub(crate) const MAX_DATA_XML: usize = 16 << 20;
/// Deepest XML read: as deep as the data reader goes.
const MAX_DATA_DEPTH: usize = 64;
/// Most nodes (elements and text) in the XML a script loads or the packet read.
const MAX_DATA_NODES: usize = 1_000_000;

/// The datasets as a script sees them: the caller's packet, read on first use.
#[derive(Default)]
pub(crate) struct DataXml {
    /// Whether the caller handed the datasets over at all ([`super::XfaEvent::datasets_read`]).
    given: bool,
    source: Option<Arc<str>>,
    tree: Option<El>,
    /// A packet was handed over but can't be read (past the size cap, not XML, no datasets
    /// element): the data here is a stand-in, which no load may be added to and no save may give.
    unreadable: bool,
}

/// Which node a `saveXML` writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DataNode {
    /// `xfa.datasets`: the whole packet.
    Datasets,
    /// `xfa.datasets.data`, `xfa.data`: the data element.
    Data,
    /// `xfa.record`: the data element's first element, the record the form is merged with.
    Record,
}

/// How XML is read: `strict` for what a script loads, lenient for the form's own packet, whose
/// `datasets` element sits one level above the data (so data as deep as a load may make reads
/// back).
fn options(strict: bool) -> Options<'static> {
    let max_depth = if strict { MAX_DATA_DEPTH } else { MAX_DATA_DEPTH.saturating_add(1) };
    Options { limits: Limits { max_input: MAX_DATA_XML, max_depth, max_nodes: MAX_DATA_NODES, ..Limits::DEFAULT }, strict, ..Options::default() }
}

/// A datasets element holding an empty data element: what a form with no data has.
fn fresh() -> El {
    El::new("xfa:datasets").with_attr("xmlns:xfa", XFA_DATA_NS).with_child(El::new("xfa:data"))
}

/// The prefix the declarations in `scope` bind to the XFA data namespace (empty: the default).
fn data_prefix(scope: &[(String, String)]) -> Option<String> {
    scope.iter().rev().find(|(_, uri)| uri == XFA_DATA_NS).map(|(name, _)| name.strip_prefix("xmlns:").unwrap_or("").to_string())
}

fn ns_decls(el: &El) -> impl Iterator<Item = (String, String)> + '_ {
    el.attrs.iter().filter(|(k, _)| k == "xmlns" || k.starts_with("xmlns:")).map(|(k, v)| (k.clone(), v.clone()))
}

/// Whether `el` is an element named `local` in the XFA data namespace, given the declarations in
/// scope at its parent.
fn is_xfa(el: &El, local: &str, scope: &[(String, String)]) -> bool {
    if el.local() != local {
        return false;
    }
    let mut scope = scope.to_vec();
    scope.extend(ns_decls(el));
    let want = if el.prefix().is_empty() { "xmlns".to_string() } else { format!("xmlns:{}", el.prefix()) };
    // An unprefixed element outside any namespace is taken too, as the data reader takes it.
    scope.iter().rev().find(|(k, _)| *k == want).map_or(el.prefix().is_empty(), |(_, uri)| uri == XFA_DATA_NS)
}

impl DataXml {
    /// The datasets the caller handed over: `None` when it didn't, `Some(None)` when the form
    /// has none.
    pub(crate) fn new(source: Option<Option<Arc<str>>>) -> DataXml {
        DataXml { given: source.is_some(), source: source.flatten(), tree: None, unreadable: false }
    }

    /// Why the data can't be used as it stands, if it can't: the caller didn't hand it over, or
    /// its packet can't be read.
    fn unusable(&mut self) -> Option<&'static str> {
        if !self.given {
            return Some("the form's data was not handed to this script (its method was named at run time)");
        }
        self.datasets();
        self.unreadable.then_some("the form's data could not be read")
    }

    /// The datasets element, read from the packet the first time. No packet reads as datasets
    /// with empty data; a packet that can't be read does too, and is marked unreadable.
    fn datasets(&mut self) -> &mut El {
        if self.tree.is_none() {
            let read = self
                .source
                .as_deref()
                .filter(|s| s.len() <= MAX_DATA_XML)
                .and_then(|s| options(false).parse(s.as_bytes()).ok())
                .filter(|el| is_xfa(el, "datasets", &[]));
            self.unreadable = self.source.is_some() && read.is_none();
            let mut el = read.unwrap_or_else(fresh);
            let scope: Vec<(String, String)> = ns_decls(&el).collect();
            if !el.elements().any(|c| is_xfa(c, "data", &scope)) {
                let prefix = data_prefix(&scope).unwrap_or_default();
                let name = if prefix.is_empty() { "data".to_string() } else { format!("{prefix}:data") };
                let mut data = El::new(name);
                if prefix.is_empty() && scope.iter().all(|(k, v)| k != "xmlns" || v != XFA_DATA_NS) {
                    data.set_attr("xmlns", XFA_DATA_NS);
                }
                el.push(data);
            }
            self.tree = Some(el);
        }
        // Set just above when it was empty.
        self.tree.get_or_insert_with(fresh)
    }

    /// The data element and the namespace declarations in scope above it (`None` only if the
    /// tree is not what [`DataXml::datasets`] makes, which it always is).
    fn data(&mut self) -> Option<(&mut El, Vec<(String, String)>)> {
        let ds = self.datasets();
        let scope: Vec<(String, String)> = ns_decls(ds).collect();
        let at = ds.children.iter().position(|c| matches!(c, Node::El(e) if is_xfa(e, "data", &scope)))?;
        match ds.children.get_mut(at) {
            Some(Node::El(e)) => Some((e, scope)),
            _ => None,
        }
    }

    /// `saveXML()` of `which`: the XML declaration and the node as XML, compact as the spec's
    /// example writes it (each tag's `>` on the next line, so no text is added inside an
    /// element) or, with `pretty`, indented. A record the data doesn't hold saves as empty text.
    /// Data that can't be used ([`DataXml::unusable`]) is an error.
    pub(crate) fn save(&mut self, which: DataNode, pretty: bool) -> Result<String, String> {
        if let Some(why) = self.unusable() {
            return Err(why.to_string());
        }
        let (el, scope) = match which {
            DataNode::Datasets => (self.datasets().clone(), Vec::new()),
            DataNode::Data => match self.data() {
                Some((data, scope)) => (data.clone(), scope),
                None => return Ok(String::new()),
            },
            DataNode::Record => {
                let Some((data, mut scope)) = self.data() else { return Ok(String::new()) };
                scope.extend(ns_decls(data));
                match data.elements().next() {
                    Some(r) => (r.clone(), scope),
                    None => return Ok(String::new()),
                }
            }
        };
        let el = with_scope(el, &scope);
        let mut out = String::from(craft_xml::DECL);
        if pretty {
            el.write_xml_pretty(&mut out, "  ");
        } else {
            write_compact(&mut out, &el, 0);
        }
        Ok(out)
    }

    /// `loadXML(xml, ignoreRoot, overwrite)` on the data or the record: the XML's root element
    /// (or, with `ignore_root`, the elements inside it) becomes the node's content (`overwrite`)
    /// or is added after it (an append-load, p. 149). Returns the new data element and the
    /// effect that makes the change, or why the XML can't be loaded. Nothing changes here until
    /// [`DataXml::commit`] is given the element. Only an overwrite of the whole data may replace
    /// data that can't be read; nothing is loaded into data the script wasn't given.
    pub(crate) fn load(&mut self, which: DataNode, xml: &str, ignore_root: bool, overwrite: bool) -> Result<(El, XfaEffect), String> {
        match self.unusable() {
            Some(why) if !self.given || !(overwrite && which == DataNode::Data) => return Err(why.to_string()),
            _ => {}
        }
        if xml.len() > MAX_DATA_XML {
            return Err(format!("the XML is longer than {} MB", MAX_DATA_XML >> 20));
        }
        let root = options(true).parse(xml.as_bytes()).map_err(|e| format!("the XML could not be read: {e}"))?;
        let loaded: Vec<Node> = if ignore_root {
            // The namespaces the root declares go with each element taken from inside it.
            let decls: Vec<(String, String)> = ns_decls(&root).collect();
            root.children
                .into_iter()
                .filter_map(|c| match c {
                    Node::El(e) => Some(Node::El(with_scope(e, &decls))),
                    _ => None,
                })
                .collect()
        } else {
            vec![Node::El(root)]
        };
        let (data, scope) = self.data().ok_or_else(|| "the form has no data element".to_string())?;
        let mut next = data.clone();
        let target = match which {
            DataNode::Data => &mut next,
            DataNode::Record => next.elements_mut().next().ok_or_else(|| "the data has no record".to_string())?,
            DataNode::Datasets => return Err("only the data takes XML".to_string()),
        };
        if overwrite {
            target.children = loaded;
        } else {
            target.children.extend(loaded);
        }
        if next.node_count() > MAX_DATA_NODES {
            return Err(format!("the data would hold more than {MAX_DATA_NODES} nodes"));
        }
        // The data element counts as a level, as the importer counts it.
        if depth_past(&next, MAX_DATA_DEPTH, 1) {
            return Err(format!("the data would nest more than {MAX_DATA_DEPTH} levels deep"));
        }
        let markup = with_scope(next.clone(), &scope).to_xml();
        if markup.len() > MAX_DATA_XML {
            return Err(format!("the data would be longer than {} MB", MAX_DATA_XML >> 20));
        }
        Ok((next, XfaEffect::LoadData { xml: markup }))
    }

    /// Make `data` (from [`DataXml::load`]) the data element here.
    /// Data that couldn't be read is readable once replaced.
    pub(crate) fn commit(&mut self, next: El) {
        if let Some((data, _)) = self.data() {
            *data = next;
            self.unreadable = false;
        }
    }
}

/// Whether `el`, at level `level`, holds an element deeper than `max` levels. Stops one level
/// past `max`, so the walk is bounded.
fn depth_past(el: &El, max: usize, level: usize) -> bool {
    level > max || el.elements().any(|c| depth_past(c, max, level.saturating_add(1)))
}

/// `el` with the namespace declarations in `scope` that it uses and doesn't make itself, so it
/// reads the same when written out alone.
fn with_scope(mut el: El, scope: &[(String, String)]) -> El {
    let mut seen: Vec<String> = Vec::new();
    for (k, v) in scope.iter().rev() {
        if seen.contains(k) || el.attrs.iter().any(|(a, _)| a == k) {
            continue;
        }
        seen.push(k.clone());
        let prefix = k.strip_prefix("xmlns:").unwrap_or("");
        if uses_prefix(&el, prefix, 0) {
            el.attrs.push((k.clone(), v.clone()));
        }
    }
    el
}

/// Whether an element in `el` is named with `prefix` (empty: an unprefixed element, which the
/// default namespace applies to), or an attribute with a non-empty one. `depth` bounds the
/// recursion, as for [`write_compact`].
fn uses_prefix(el: &El, prefix: &str, depth: usize) -> bool {
    if depth > MAX_DATA_DEPTH.saturating_add(2) {
        return false;
    }
    let named = |name: &str| name.split_once(':').map_or("", |(p, _)| p) == prefix;
    named(&el.name)
        || (!prefix.is_empty() && el.attrs.iter().any(|(k, _)| !k.starts_with("xmlns") && named(k)))
        || el.elements().any(|c| uses_prefix(c, prefix, depth.saturating_add(1)))
}

/// `el` as the spec's Example 12.7 writes it (XFA 3.3 p. 424): every tag's closing `>` begins a
/// line, so the lines break inside tags and the text is exactly the data's. Names that aren't
/// XML names are left out with their content, as [`El::write_xml`] leaves them. `depth` bounds
/// the recursion; the trees written here are never deeper than the reader allows.
fn write_compact(out: &mut String, el: &El, depth: usize) {
    if depth > MAX_DATA_DEPTH.saturating_add(2) || !craft_xml::is_name(&el.name) {
        return;
    }
    out.push('<');
    out.push_str(&el.name);
    for (k, v) in el.attrs.iter().filter(|(k, _)| craft_xml::is_name(k)) {
        out.push(' ');
        out.push_str(k);
        out.push_str("=\"");
        craft_xml::push_esc_attr(out, v);
        out.push('"');
    }
    if el.children.is_empty() {
        out.push_str("\n/>");
        return;
    }
    out.push_str("\n>");
    for c in &el.children {
        match c {
            Node::El(e) => write_compact(out, e, depth.saturating_add(1)),
            Node::Text(t) | Node::CData(t) => craft_xml::push_esc(out, t),
            Node::Pi { .. } | Node::Comment(_) => {}
        }
    }
    out.push_str("</");
    out.push_str(&el.name);
    out.push_str("\n>");
}

// ── the script methods ──────────────────────────────────────────────────────────────────────

/// `saveXML` on `which`, as a function for a script to call.
pub(super) fn save_method(ctx: &mut Context, which: DataNode) -> JsValue {
    let f = match which {
        DataNode::Datasets => save_datasets,
        DataNode::Data => save_data,
        DataNode::Record => save_record,
    };
    function(ctx, NativeFunction::from_fn_ptr(f)).into()
}

/// `loadXML` on the data or the record, as a function for a script to call.
pub(super) fn load_method(ctx: &mut Context, which: DataNode) -> JsValue {
    let f = match which {
        DataNode::Record => load_record,
        DataNode::Data | DataNode::Datasets => load_data,
    };
    function(ctx, NativeFunction::from_fn_ptr(f)).into()
}

fn load_data(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    load(args, ctx, DataNode::Data)
}

fn load_record(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    load(args, ctx, DataNode::Record)
}

fn save_datasets(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    save(args, ctx, DataNode::Datasets)
}

fn save_data(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    save(args, ctx, DataNode::Data)
}

fn save_record(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    save(args, ctx, DataNode::Record)
}

/// `saveXML([format])`: `"pretty"` indents; anything else (or nothing) writes it compact.
fn save(args: &[JsValue], ctx: &mut Context, which: DataNode) -> JsResult<JsValue> {
    let format = arg(args, 0);
    let pretty = !format.is_undefined() && text(&format, ctx)? == "pretty";
    let saved = host(ctx)?.borrow_mut().data_xml.save(which, pretty);
    match saved {
        Ok(xml) => Ok(s(&xml)),
        Err(why) => Err(general_error(ctx, &format!("saveXML: {why}"))),
    }
}

/// `loadXML(xml[, ignoreRoot[, overwrite]])` on `which`: `ignoreRoot` is true and `overwrite`
/// false unless given. XML that can't be read, or data past the limits, throws an error the
/// script can catch, and nothing changes.
fn load(args: &[JsValue], ctx: &mut Context, which: DataNode) -> JsResult<JsValue> {
    let xml = arg(args, 0);
    let xml = if xml.is_null() || xml.is_undefined() { String::new() } else { text(&xml, ctx)? };
    let flag = |v: JsValue, default: bool| if v.is_undefined() { default } else { v.to_boolean() };
    let ignore_root = flag(arg(args, 1), true);
    let overwrite = flag(arg(args, 2), false);
    let loaded = host(ctx)?.borrow_mut().data_xml.load(which, &xml, ignore_root, overwrite);
    let (next, effect) = match loaded {
        Ok(l) => l,
        Err(why) => return Err(general_error(ctx, &format!("loadXML: {why}"))),
    };
    let mut h = host(ctx)?.borrow_mut();
    let bytes = payload(&effect);
    if !h.reserve(&effect, bytes) {
        drop(h);
        return Err(general_error(ctx, "loadXML: the script changed more than a run keeps; the data was not loaded"));
    }
    h.data_xml.commit(next);
    h.record(effect);
    Ok(JsValue::undefined())
}

#[cfg(test)]
#[path = "dataxml_tests.rs"]
mod tests;
