use super::{DataNode, DataPath, Field, MAX_DEPTH, MAX_NODES, Node, SomIndices, Template, XFA_DATA_NS};

/// `n` as a data node; `attributes`: whether elements keep their attributes. A group keeps
/// them too, so that once a script empties it they bind as a data value's do.
fn to_node(n: crate::xml::Node, depth: usize, attributes: bool) -> DataNode {
    let name = n.tag_name().name().to_string();
    let children: Vec<DataNode> =
        if depth < MAX_DEPTH { n.children().filter(|c| c.is_element()).map(|c| to_node(c, depth + 1, attributes)).collect() } else { Vec::new() };
    // The text of a leaf is its value (its text nodes: a comment is not part of it); a
    // container's own text is whitespace.
    let text = if children.is_empty() { n.children().filter(|c| c.is_text()).filter_map(|c| c.text()).collect::<String>() } else { String::new() };
    let group = n.attribute((XFA_DATA_NS, "dataNode")) == Some("dataGroup");
    // Namespaced attributes (`xfa:dataNode`, `xmlns`) direct the loader and are not data.
    let attributes = if attributes {
        n.attributes().filter(|a| a.namespace().is_none()).map(|a| (a.name().to_string(), a.value().to_string())).collect()
    } else {
        Vec::new()
    };
    DataNode { name, text, children, group, attributes }
}

/// Whether the template in `doc` binds direct matches only: its root subform says
/// `mergeMode="matchTemplate"` (XFA 3.3 p. 172), itself or through the prototype it uses, as
/// the template parser reads it. No field is left to bind to an attribute then.
fn match_template(doc: &crate::xml::Document) -> bool {
    let root = doc.root_element();
    let is_template = |n: &crate::xml::Node| n.is_element() && n.tag_name().name() == "template";
    let template = if is_template(&root) { Some(root) } else { root.children().find(|n| is_template(n) && first_subform(*n).is_some()) };
    let Some(template) = template else { return false };
    let Some(sf) = first_subform(template) else { return false };
    if let Some(mode) = sf.attribute("mergeMode") {
        return mode == "matchTemplate";
    }
    let uses = |a: &str| sf.attribute(a).is_some_and(|u| !u.trim().is_empty());
    if !uses("use") && !uses("usehref") {
        return false;
    }
    // Resolved within the prototype writer's own budgets; past them the template is read as
    // it is, as the parser reads it.
    let Some(expanded) = crate::proto::expand(template).0 else { return false };
    let opts = crate::xml::ParsingOptions { allow_dtd: false, nodes_limit: MAX_NODES };
    crate::xml::Document::parse_with_options(&expanded, opts)
        .ok()
        .and_then(|d| first_subform(d.root_element()).map(|sf| sf.attribute("mergeMode") == Some("matchTemplate")))
        .unwrap_or(false)
}

/// The first `subform` child of `n`.
fn first_subform(n: crate::xml::Node<'_>) -> Option<crate::xml::Node<'_>> {
    n.children().find(|c| c.is_element() && c.tag_name().name() == "subform")
}

/// The `xfa:data` element of the datasets packet in `xdp` (or a bare datasets document), as a
/// tree whose root is that element. Data values keep their attributes, unless the XDP's template
/// binds in `matchTemplate` mode.
pub fn parse_datasets(xdp: &str) -> Option<DataNode> {
    if crate::xml_nesting_depth(xdp) > crate::MAX_XML_DEPTH {
        return None;
    }
    let opts = crate::xml::ParsingOptions { allow_dtd: false, nodes_limit: MAX_NODES };
    let doc = crate::xml::Document::parse_with_options(xdp, opts).ok()?;
    let datasets = doc.descendants().find(|n| n.is_element() && n.tag_name().name() == "datasets")?;
    let data = datasets.children().find(|n| n.is_element() && n.tag_name().name() == "data")?;
    Some(to_node(data, 0, !match_template(&doc)))
}

/// The `xfa:data` element of a datasets packet as the datasets writer reads it before changing it:
/// a packet of an array may use the `xfa` and `xdp` prefixes its XDP envelope declares, so it is
/// read inside an element declaring them when it doesn't parse alone, and the datasets element in
/// the XFA data namespace is preferred over another with the same local name. Reading the packet
/// any other way could miss the values the writer put in it.
pub(super) fn parse_datasets_packet(text: &str) -> Option<DataNode> {
    if crate::xml_nesting_depth(text) > crate::MAX_XML_DEPTH {
        return None;
    }
    let opts = || crate::xml::ParsingOptions { allow_dtd: false, nodes_limit: MAX_NODES };
    let wrapped;
    let doc = match crate::xml::Document::parse_with_options(text, opts()) {
        Ok(d) => d,
        Err(_) => {
            wrapped = format!("{}{text}{}", super::merge::WRAP_OPEN, super::merge::WRAP_CLOSE);
            crate::xml::Document::parse_with_options(&wrapped, opts()).ok()?
        }
    };
    let is = |n: &crate::xml::Node, name: &str| n.is_element() && n.tag_name().name() == name;
    let datasets = doc
        .descendants()
        .find(|n| is(n, "datasets") && n.tag_name().namespace() == Some(super::XFA_DATA_NS))
        .or_else(|| doc.descendants().find(|n| is(n, "datasets")))?;
    let data = datasets.children().find(|n| is(n, "data"))?;
    Some(to_node(data, 0, true))
}

/// The data path a SOM expression names: `form[0].#subform[0].name[1]` → `[(form, 0), (name, 1)]`.
/// Unnamed containers (`#subform`) have no data node.
pub fn som_to_path(som: &str) -> DataPath {
    som.split('.')
        .filter_map(|seg| {
            let seg = seg.trim();
            if seg.is_empty() || seg.starts_with('#') || seg.starts_with('$') {
                return None;
            }
            let (name, idx) = match seg.split_once('[') {
                Some((n, rest)) => (n, rest.trim_end_matches(']').parse::<usize>().unwrap_or(0)),
                None => (seg, 0),
            };
            Some((name.to_string(), idx.min(100_000)))
        })
        .collect()
}

/// The data path the object at `som` binds to: [`som_to_path`] without the areas on the way.
/// An area is a named container in the form, so it is part of SOM expressions, but only
/// subforms, exclusion groups and fields are data scopes: what an area holds binds under the
/// area's parent, as Adobe's viewers write it. The template tells which segments are areas;
/// segments it doesn't have (page-set objects, or a SOM from another template) are kept.
pub fn data_path(tpl: &Template, som: &str) -> DataPath {
    let mut out = DataPath::new();
    // The template children the next segment is looked up in; `None` until the root matched,
    // and again once a segment is not a container the template has.
    let mut level: Option<&[Node]> = None;
    let segments = som_to_path(som);
    let page_area_index = page_area_index(tpl, &segments);
    for (i, (name, index)) in segments.into_iter().enumerate() {
        // A page area's SOM index is the page made from it; see [`page_area_index`].
        let index = if i == 0 { page_area_index.unwrap_or(index) } else { index };
        let found = match level {
            None if i == 0 && tpl.root.common.name.as_deref() == Some(name.as_str()) => Some(Container::Children(&tpl.root.children)),
            None => None,
            Some(children) => match named(children, &name, 0) {
                Some(Node::Subform(sf)) => Some(Container::Children(&sf.children)),
                Some(Node::Area(a)) => Some(Container::Area(&a.children)),
                _ => None,
            },
        };
        match found {
            Some(Container::Area(children)) => level = Some(children),
            Some(Container::Children(children)) => {
                level = Some(children);
                out.push((name, index));
            }
            None => {
                level = None;
                out.push((name, index));
            }
        }
    }
    out
}

/// For a SOM path that starts at a page area (`Area[n].…`), the index its first segment takes in
/// the data path, `None` for any other path. Each page made from a page area has its own SOM
/// index, so the master content repeated on each page (a page number, an office-use box) binds
/// apart on every page. A field whose bind shares one data node (`match="global"`, or an
/// explicit data reference, which is not resolved) binds as instance 0 on each page instead, so
/// it shows the same value on all of them (XFA 3.3, "Page Background": a page-background field
/// binds only through an explicit data reference).
fn page_area_index(tpl: &Template, segments: &[(String, usize)]) -> Option<usize> {
    let (_, instance) = segments.first()?;
    let target = page_area_object(tpl, segments)?;
    let shared = matches!(target, Some(Node::Field(f)) if f.data_shared);
    Some(if shared { 0 } else { *instance })
}

/// For a SOM path that starts at a page area (`Area[n].…`), the template object the rest of the
/// path names inside the area's own content (`None` inside: the path names the area itself).
/// `None` for any other path, or one naming an object the area doesn't have.
fn page_area_object<'a>(tpl: &'a Template, segments: &[(String, usize)]) -> Option<Option<&'a Node>> {
    let ((first, _), rest) = segments.split_first()?;
    if tpl.root.common.name.as_deref() == Some(first.as_str()) {
        return None;
    }
    let areas = tpl.root.page_set.as_ref()?;
    let area = areas.areas.iter().find(|a| a.name.as_deref() == Some(first.as_str()))?;
    let mut nodes: &[Node] = &area.items;
    let mut target = None;
    for (name, index) in rest {
        let found = named_at(nodes, name, *index, 0)?;
        target = Some(found);
        nodes = match found {
            Node::Subform(sf) => &sf.children,
            Node::Area(a) => &a.children,
            _ => &[],
        };
    }
    Some(target)
}

/// Whether any field of the template binds to a data node it may share ([`binds_shared_data`]),
/// so a form without one can skip looking for the copies of a field.
pub fn has_shared_bindings(tpl: &Template) -> bool {
    fn any(nodes: &[Node], depth: usize) -> bool {
        depth <= MAX_DEPTH
            && nodes.iter().any(|n| match n {
                Node::Field(f) => f.data_shared,
                Node::Subform(sf) => {
                    any(&sf.children, depth + 1) || sf.page_set.as_ref().is_some_and(|ps| ps.areas.iter().any(|a| any(&a.items, depth + 1)))
                }
                Node::Area(a) => any(&a.children, depth + 1),
                Node::ExclGroup(_) | Node::Draw(_) => false,
            })
    }
    any(&tpl.root.children, 0) || tpl.root.page_set.as_ref().is_some_and(|ps| ps.areas.iter().any(|a| any(&a.items, 0)))
}

/// Whether the field at `som` is bound to a data node that its copies may share (`match="global"`,
/// or an explicit data reference), rather than to one of its own. Only the field's own
/// [`data_path`] is used: an explicit reference is not resolved, so two fields count as sharing a
/// node only when they have the same data path and [`shared_bind`] gives both the same reference
/// (the copies of a global field on each page a master page lays out). Two global fields in
/// different subforms, or fields with the same name and different references, stay separate. A
/// field of the form's own content or of a page area; `false` for anything else.
pub fn binds_shared_data(tpl: &Template, som: &str) -> bool {
    shared_bind(tpl, som).is_some()
}

/// What the field at `som` binds shared, as [`binds_shared_data`] finds it: `None` when it does
/// not; else `Some(reference)`, the text of its explicit data reference (`None` for a bind that
/// is only `match="global"`, kept as written and not resolved). Fields share a data node only
/// when their data paths and these references are equal.
pub fn shared_bind(tpl: &Template, som: &str) -> Option<Option<String>> {
    let segments = som_to_path(som);
    let field = match page_area_object(tpl, &segments) {
        Some(target) => target,
        None => template_object(tpl, som),
    };
    match field {
        Some(Node::Field(f)) if f.data_shared => Some(f.data_ref.clone()),
        _ => None,
    }
}

enum Container<'a> {
    Children(&'a [Node]),
    /// Contents bind under the area's parent.
    Area(&'a [Node]),
}

/// The child of `nodes` named `name`, looking through unnamed subforms and areas (which have no
/// SOM segment of their own).
fn named<'a>(nodes: &'a [Node], name: &str, depth: usize) -> Option<&'a Node> {
    if depth > MAX_DEPTH {
        return None;
    }
    nodes.iter().find(|n| n.common().name.as_deref() == Some(name)).or_else(|| {
        nodes.iter().find_map(|n| match n {
            Node::Subform(sf) if sf.common.name.is_none() => named(&sf.children, name, depth + 1),
            Node::Area(a) if a.common.name.is_none() => named(&a.children, name, depth + 1),
            _ => None,
        })
    })
}

/// The child of `nodes` the SOM segment `name[index]` names, numbered as the form numbers its
/// objects ([`SomIndices`]): same-named siblings count up, and the instances of a repeating
/// subform take the numbers from its own on. Unnamed subforms and areas are looked through,
/// as [`named`] does.
fn named_at<'a>(nodes: &'a [Node], name: &str, index: usize, depth: usize) -> Option<&'a Node> {
    if depth > MAX_DEPTH {
        return None;
    }
    let sibs = SomIndices::of(nodes);
    let mut repeating = None;
    for (i, n) in nodes.iter().enumerate() {
        if n.common().name.as_deref() != Some(name) {
            continue;
        }
        let sib = sibs.at(i);
        if sib == index {
            return Some(n);
        }
        if sib < index && matches!(n, Node::Subform(sf) if sf.occur.max != Some(1)) {
            repeating = Some(n);
        }
    }
    repeating.or_else(|| {
        nodes.iter().find_map(|n| match n {
            Node::Subform(sf) if sf.common.name.is_none() => named_at(&sf.children, name, index, depth + 1),
            Node::Area(a) if a.common.name.is_none() => named_at(&a.children, name, index, depth + 1),
            _ => None,
        })
    })
}

/// The template field the object at a SOM path is an instance of, each segment's number counted
/// as the form counts it ([`named_at`]). `None` when the template has no such field, or it is
/// a button of an exclusion group (whose buttons take their value from the group).
pub(crate) fn template_field<'a>(tpl: &'a Template, som: &str) -> Option<&'a Field> {
    match template_object(tpl, som)? {
        Node::Field(f) => Some(f),
        _ => None,
    }
}

/// The template object (field, exclusion group, subform...) the object at a SOM path is an
/// instance of, found as [`template_field`] finds a field. `None` for the root and for a button
/// of an exclusion group.
pub(crate) fn template_object<'a>(tpl: &'a Template, som: &str) -> Option<&'a Node> {
    let path = som_to_path(som);
    let ((root, _), rest) = path.split_first()?;
    if tpl.root.common.name.as_deref() != Some(root.as_str()) {
        return None;
    }
    let ((last, last_index), inner) = rest.split_last()?;
    let mut children: &[Node] = &tpl.root.children;
    for (name, index) in inner {
        children = match named_at(children, name, *index, 0)? {
            Node::Subform(sf) => &sf.children,
            Node::Area(a) => &a.children,
            _ => return None,
        };
    }
    named_at(children, last, *last_index, 0)
}

/// Every field with an `id`, with the SOM path [`fields_with_som`] gives it.
pub(crate) fn fields_with_ids(tpl: &Template) -> Vec<(&str, String, &Field)> {
    fields_with_som(tpl).into_iter().filter_map(|(som, f)| Some((f.common.id.as_deref()?, som, f))).collect()
}

/// Every field, with the SOM path the layout gives it: the root subform's fields under the
/// root, a page area's under the area (as master pages lay them out), each named object adding
/// its name and its number among its siblings (repeating subforms as their first instance).
/// Bounded by [`MAX_DEPTH`].
pub(crate) fn fields_with_som(tpl: &Template) -> Vec<(String, &Field)> {
    fn walk<'a>(nodes: &'a [Node], som: &str, out: &mut Vec<(String, &'a Field)>, depth: usize) {
        if depth > MAX_DEPTH {
            return;
        }
        let sibs = SomIndices::of(nodes);
        for (i, n) in nodes.iter().enumerate() {
            let here = match &n.common().name {
                Some(name) if som.is_empty() => format!("{name}[{}]", sibs.at(i)),
                Some(name) => format!("{som}.{name}[{}]", sibs.at(i)),
                None => som.to_string(),
            };
            match n {
                Node::Field(f) => out.push((here, f)),
                Node::Subform(s) => {
                    walk(&s.children, &here, out, depth + 1);
                    if let Some(ps) = &s.page_set {
                        for a in &ps.areas {
                            walk(&a.items, &a.name.as_ref().map(|n| format!("{n}[0]")).unwrap_or_default(), out, depth + 1);
                        }
                    }
                }
                Node::Area(a) => walk(&a.children, &here, out, depth + 1),
                Node::ExclGroup(_) | Node::Draw(_) => {}
            }
        }
    }
    let mut out = Vec::new();
    let root = tpl.root.common.name.as_ref().map(|n| format!("{n}[0]")).unwrap_or_default();
    walk(&tpl.root.children, &root, &mut out, 1);
    if let Some(ps) = &tpl.root.page_set {
        for a in &ps.areas {
            walk(&a.items, &a.name.as_ref().map(|n| format!("{n}[0]")).unwrap_or_default(), &mut out, 1);
        }
    }
    out
}

/// The data paths `tpl`'s fields bind to, by name: indices are dropped, as [`fields_with_som`]
/// lists a repeating subform's fields once. Empty without a template.
#[derive(Debug, Default)]
pub(crate) struct BoundNames(std::collections::HashSet<Vec<String>>);

impl BoundNames {
    pub(crate) fn of(tpl: Option<&Template>) -> Self {
        let Some(tpl) = tpl else { return Self::default() };
        Self(fields_with_som(tpl).iter().map(|(som, _)| data_path(tpl, som).into_iter().map(|(n, _)| n).collect()).collect())
    }

    /// Does a field bind the node named `name` under `parent`?
    pub(crate) fn binds(&self, parent: &[(String, usize)], name: &str) -> bool {
        let key: Vec<String> = parent.iter().map(|(n, _)| n.clone()).chain(std::iter::once(name.to_string())).collect();
        self.0.contains(&key)
    }
}

pub(super) fn path_som(path: &DataPath) -> String {
    path.iter().map(|(n, i)| format!("{n}[{i}]")).collect::<Vec<_>>().join(".")
}
