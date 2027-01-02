use super::{DataNode, DataPath, Field, MAX_DEPTH, MAX_NODES, Node, SomIndices, Template, XFA_DATA_NS, XfaError};

fn to_node(n: crate::xml::Node, depth: usize) -> DataNode {
    let name = n.tag_name().name().to_string();
    let children: Vec<DataNode> =
        if depth < MAX_DEPTH { n.children().filter(|c| c.is_element()).map(|c| to_node(c, depth + 1)).collect() } else { Vec::new() };
    // The text of a leaf is its value (its text nodes: a comment is not part of it); a
    // container's own text is whitespace.
    let text = if children.is_empty() { n.children().filter(|c| c.is_text()).filter_map(|c| c.text()).collect::<String>() } else { String::new() };
    let group = n.attribute((XFA_DATA_NS, "dataNode")) == Some("dataGroup");
    DataNode { name, text, children, group }
}

/// The `xfa:data` element of the datasets packet in `xdp` (or a bare datasets document), as a
/// tree whose root is that element.
pub fn parse_datasets(xdp: &str) -> Option<DataNode> {
    if crate::xml_nesting_depth(xdp) > crate::MAX_XML_DEPTH {
        return None;
    }
    let opts = crate::xml::ParsingOptions { allow_dtd: false, nodes_limit: MAX_NODES };
    let doc = crate::xml::Document::parse_with_options(xdp, opts).ok()?;
    let datasets = doc.descendants().find(|n| n.is_element() && n.tag_name().name() == "datasets")?;
    let data = datasets.children().find(|n| n.is_element() && n.tag_name().name() == "data")?;
    Some(to_node(data, 0))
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
    Some(to_node(data, 0))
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
    let path = default_data_path(tpl, som);
    tpl.data_refs.get(&path).cloned().unwrap_or(path)
}

/// Data paths to reset for a template field in all its instances. A row can use a
/// different binding from the first row; enumerate the original field paths, not the
/// first target's name. Mapped sources also represent rows without a default data node.
/// An absent, unmapped field already has its default; do not materialize it on reset.
pub fn field_instance_data_paths(tpl: &Template, data: &DataNode, som: &str) -> Vec<DataPath> {
    let source = default_data_path(tpl, som);
    let Some((_, index)) = source.last() else { return Vec::new() };
    let names: Vec<_> = source.iter().map(|(name, _)| name.clone()).collect();
    let cap = crate::script::MAX_FORM_NODES;
    let mut paths = std::collections::BTreeSet::new();
    for path in data.paths_named(&names, cap) {
        if path.last().is_some_and(|(_, i)| i == index) {
            paths.insert(tpl.data_refs.get(&path).cloned().unwrap_or(path));
        }
    }
    for (from, target) in &tpl.data_refs {
        if paths.len() >= cap {
            break;
        }
        if from.len() == names.len()
            && from.last().is_some_and(|(_, i)| i == index)
            && from.iter().zip(&names).all(|((name, _), expected)| name == expected)
        {
            paths.insert(target.clone());
        }
    }
    paths.into_iter().collect()
}

pub(crate) fn default_data_path(tpl: &Template, som: &str) -> DataPath {
    let mut out = DataPath::new();
    // The children the next segment is looked up in; a named root must match first,
    // whereas an unnamed root has no segment. None once a segment cannot be matched.
    let segments = som_to_path(som);
    let page_area_index = page_area_index(tpl, &segments);
    let mut level: Option<&[Node]> = (tpl.root.common.name.is_none() && page_area_index.is_none()).then_some(tpl.root.children.as_slice());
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

/// Where the fields with an explicit data reference bind in the datasets of `xdp`
/// ([`Template::data_refs`]). `$` is the data node of the nearest subform that has one, so a
/// subform without data of its own is passed over (#5442). A reference to a node the data doesn't
/// have, or that another field binds to, is left out: the field keeps its default path.
pub(crate) fn resolve_data_refs(tpl: &Template, xdp: &str) -> std::collections::BTreeMap<DataPath, DataPath> {
    resolve_data_refs_for(tpl, xdp, None).unwrap_or_default()
}

/// A saved association may predate a scope made by ordinary edits. Still require each
/// restored path to name the field's own explicit reference and to pass the same collision
/// and instance checks as a newly resolved reference.
pub(crate) fn resolve_data_refs_for(
    tpl: &Template,
    xdp: &str,
    saved: Option<&std::collections::BTreeMap<DataPath, DataPath>>,
) -> Result<std::collections::BTreeMap<DataPath, DataPath>, XfaError> {
    let objects = data_objects(tpl);
    let has_ref = |node: &Node| matches!(node, Node::Field(f) if !f.relative_data_ref.is_empty());
    if saved.is_some_and(|m| m.is_empty()) || !objects.iter().any(|(_, node)| has_ref(node)) {
        return Ok(Default::default());
    }
    let Some(data) = parse_datasets(xdp) else { return Ok(Default::default()) };
    // A reference may name many repeated data scopes. Bound both the number and the
    // retained bytes of their indexed paths, including temporary target matches. A partial
    // map could miss a collision, so fall back to default paths if the budget is exceeded.
    const MAX_BINDING_BYTES: usize = 64 << 20;
    // A miss still scans children. Share the work budget across all references/scopes,
    // including the indexed lookups used to check nearest scope and collisions.
    const MAX_BINDING_SCAN: usize = 8_000_000;
    let mut remaining = MAX_BINDING_SCAN;
    let mut bytes = 0usize;
    let names = |path: &[(String, usize)]| path.iter().map(|(name, _)| name.clone()).collect::<Vec<_>>();
    // Preserve the conservative collision check by names across template objects. Each
    // object contributes once for a target name path, even if it has several instances.
    let mut bound = std::collections::HashMap::<Vec<String>, usize>::new();
    let mut found = Vec::new();
    let retained = saved.map(RetainedBindings::new);
    for (som, node) in &objects {
        if matches!(node, Node::Field(f) if !f.binds_data()) {
            continue;
        }
        let path = default_data_path(tpl, som);
        let path_names = names(&path);
        *bound.entry(path_names.clone()).or_default() += 1;
        let Node::Field(f) = node else { continue };
        if f.relative_data_ref.is_empty() || path.len() > MAX_DEPTH {
            continue;
        }
        let min = usize::from(tpl.root.common.name.is_some());
        for keep in (min..path.len()).rev() {
            // Later instances below the retained scope must not share the first instance's node.
            if path[keep..].iter().any(|(_, i)| *i != 0) {
                continue;
            }
            let target_names: Vec<String> = path_names.iter().take(keep).chain(&f.relative_data_ref).cloned().collect();
            if target_names.len() > MAX_DEPTH {
                continue;
            }
            let width = path_names.iter().chain(&target_names).fold(std::mem::size_of::<(DataPath, DataPath)>(), |n, name| {
                n.saturating_add(name.len()).saturating_add(std::mem::size_of::<(String, usize)>())
            });
            let cap =
                ((MAX_BINDING_BYTES.saturating_sub(bytes)) / width).min(crate::script::MAX_FORM_NODES.saturating_sub(found.len())).saturating_add(1);
            let targets = match &retained {
                Some(retained) => retained.targets(&data, &path, &target_names, keep, cap, &mut remaining)?,
                None => data.paths_named_with_budget(&target_names, cap, &mut remaining).ok_or_else(binding_limit)?,
            };
            if targets.len() == cap {
                return Err(binding_limit());
            }
            let mut mapped = false;
            for target in targets {
                // Ref segments name the first instance, but retained subform segments can
                // have their own distinct instance numbers.
                if target.iter().any(|(_, i)| *i >= super::MAX_INDEX) || target[keep..].iter().any(|(_, i)| *i != 0) {
                    continue;
                }
                let mut from = target[..keep].to_vec();
                from.extend_from_slice(&path[keep..]);
                // Resolve $ against the closest existing data scope, not the closest scope
                // that happens to contain the target. An unnamed root has the data root as
                // its scope; never climb past a named root.
                let valid = if let Some(saved) = saved {
                    saved.get(&from) == Some(&target)
                } else {
                    let mut nearest = None;
                    for n in (min..from.len()).rev() {
                        match data.get_with_budget(&from[..n], &mut remaining) {
                            Ok(Some(_)) => {
                                nearest = Some(n);
                                break;
                            }
                            Ok(None) => {}
                            Err(()) => return Err(binding_limit()),
                        }
                    }
                    let Ok(existing) = data.get_with_budget(&from, &mut remaining) else { return Err(binding_limit()) };
                    nearest == Some(keep) && existing.is_none()
                };
                if !valid {
                    continue;
                }
                bytes += width;
                found.push((from, target));
                mapped = true;
            }
            if mapped {
                *bound.entry(target_names).or_default() += 1;
            }
        }
    }
    let alone = |path: &DataPath| bound.get(&names(path)) == Some(&1);
    let mut resolved = std::collections::BTreeMap::new();
    for (path, target) in found {
        if !alone(&path) || !alone(&target) {
            continue;
        }
        // A bound list consumes its value children, even though its binding names the parent.
        if target.last().is_some_and(|(name, _)| name == "value") && bound.contains_key(&names(&target[..target.len() - 1])) {
            let Ok(parent) = data.get_with_budget(&target[..target.len() - 1], &mut remaining) else { return Err(binding_limit()) };
            if let Some(parent) = parent {
                let Some(left) = remaining.checked_sub(parent.children.len()) else { return Err(binding_limit()) };
                remaining = left;
                if parent.holds_picks() {
                    continue;
                }
            }
        }
        resolved.insert(path, target);
    }
    Ok(resolved)
}

fn binding_limit() -> XfaError {
    XfaError::TooLarge("the XFA data binding validation exceeds its work or size limit".into())
}

/// Retaining an association requires checking only its actual indexed source and target.
/// Scanning unrelated names again is both unnecessary and can exhaust the discovery budget
/// after ordinary edits grow the data. Keep the same template, instance and collision tests.
type RetainedPairs<'a> = Vec<(&'a DataPath, &'a DataPath)>;
struct RetainedBindings<'a> {
    by_source: std::collections::HashMap<Vec<&'a str>, RetainedPairs<'a>>,
}

impl<'a> RetainedBindings<'a> {
    fn new(saved: &'a std::collections::BTreeMap<DataPath, DataPath>) -> Self {
        let mut by_source = std::collections::HashMap::<_, RetainedPairs<'a>>::new();
        for (from, target) in saved {
            by_source.entry(from.iter().map(|(name, _)| name.as_str()).collect()).or_default().push((from, target));
        }
        Self { by_source }
    }

    fn targets(
        &self,
        data: &DataNode,
        path: &DataPath,
        target_names: &[String],
        keep: usize,
        cap: usize,
        remaining: &mut usize,
    ) -> Result<Vec<DataPath>, XfaError> {
        let key: Vec<_> = path.iter().map(|(name, _)| name.as_str()).collect();
        let mut targets = Vec::new();
        for &(from, target) in self.by_source.get(&key).into_iter().flatten() {
            *remaining = remaining.checked_sub(1).ok_or_else(binding_limit)?;
            // This is the same source the discovery walk would build from the retained
            // scope of a matching target, with the template's own indices below it.
            if from.get(keep..) != Some(&path[keep..])
                || target.get(..keep) != from.get(..keep)
                || target.len() != target_names.len()
                || !target.iter().zip(target_names).all(|((name, _), expected)| name == expected)
            {
                continue;
            }
            if data.get_with_budget(target, remaining).map_err(|()| binding_limit())?.is_some() {
                targets.push(target.clone());
                if targets.len() == cap {
                    break;
                }
            }
        }
        Ok(targets)
    }
}

/// Recalculate the binding-dependent paths used by relayout.
pub(crate) fn refresh_binding_paths(tpl: &mut Template) {
    let mut embedded = std::collections::BTreeSet::new();
    let mut drawn = std::collections::BTreeSet::new();
    let names = |path: &DataPath| path.iter().map(|(name, _)| name.clone()).collect::<Vec<_>>();
    for (som, f) in fields_with_som(tpl) {
        let is_embedded = f.common.id.as_ref().is_some_and(|id| tpl.embedded.contains(id));
        if !is_embedded && !f.draws_data_as_text() {
            continue;
        }
        let path = names(&default_data_path(tpl, &som));
        if is_embedded {
            embedded.insert(path.clone());
        }
        if f.draws_data_as_text() {
            drawn.insert(path);
        }
    }
    // A template field's first instance may use its default path while later ones bind
    // elsewhere (or vice versa). Match each association by the original field names,
    // without treating the resolved targets themselves as template sources.
    let mut embedded_targets = std::collections::BTreeSet::new();
    let mut drawn_targets = std::collections::BTreeSet::new();
    for (source, target) in &tpl.data_refs {
        let source = names(source);
        if embedded.contains(&source) {
            embedded_targets.insert(names(target));
        }
        if drawn.contains(&source) {
            drawn_targets.insert(names(target));
        }
    }
    embedded.extend(embedded_targets);
    drawn.extend(drawn_targets);
    tpl.embedded_paths = embedded;
    tpl.drawn_paths = drawn;
}

/// Remove the mappings of a deleted instance and shift later siblings on both sides.
pub fn remove_instance_bindings(tpl: &mut Template, removed: &DataPath) {
    let Some(((name, index), parent)) = removed.split_last() else { return };
    let shift = |mut path: DataPath| -> Option<DataPath> {
        if path.starts_with(parent)
            && let Some((n, i)) = path.get_mut(parent.len())
            && n == name
        {
            if *i == *index {
                return None;
            }
            if *i > *index {
                *i -= 1;
            }
        }
        Some(path)
    };
    tpl.data_refs = std::mem::take(&mut tpl.data_refs)
        .into_iter()
        .filter_map(|(source, target)| {
            let source = shift(source)?;
            // A surviving field whose target was removed must not write into its replacement.
            Some((source, shift(target)?))
        })
        .collect();
    refresh_binding_paths(tpl);
}

/// For a SOM path that starts at a page area (`Area[n].â€¦`), the index its first segment takes in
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

/// Every field, with its template SOM path (excluding exclusion group buttons).
pub(crate) fn fields_with_som(tpl: &Template) -> Vec<(String, &Field)> {
    data_objects(tpl)
        .into_iter()
        .filter_map(|(som, node)| match node {
            Node::Field(f) => Some((som, f.as_ref())),
            _ => None,
        })
        .collect()
}

/// Every field with an `id` ([`data_objects`]).
pub(crate) fn fields_with_ids(tpl: &Template) -> Vec<(&str, String, &Field)> {
    data_objects(tpl)
        .into_iter()
        .filter_map(|(som, node)| match node {
            Node::Field(f) => Some((f.common.id.as_deref()?, som, f.as_ref())),
            _ => None,
        })
        .collect()
}

/// Every field and exclusion group, with the SOM path the layout gives it: the root subform's
/// fields under the root, a page area's under the area (as master pages lay them out), each
/// named object adding its name and its number among its siblings (repeating subforms as their
/// first instance). Bounded by [`MAX_DEPTH`].
fn data_objects(tpl: &Template) -> Vec<(String, &Node)> {
    fn walk<'a>(nodes: &'a [Node], som: &str, out: &mut Vec<(String, &'a Node)>, depth: usize) {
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
                Node::Field(_) | Node::ExclGroup(_) => out.push((here, n)),
                Node::Subform(s) => {
                    walk(&s.children, &here, out, depth + 1);
                    if let Some(ps) = &s.page_set {
                        for a in &ps.areas {
                            walk(&a.items, &a.name.as_ref().map(|n| format!("{n}[0]")).unwrap_or_default(), out, depth + 1);
                        }
                    }
                }
                Node::Area(a) => walk(&a.children, &here, out, depth + 1),
                Node::Draw(_) => {}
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

pub(super) fn path_som(path: &DataPath) -> String {
    path.iter().map(|(n, i)| format!("{n}[{i}]")).collect::<Vec<_>>().join(".")
}
