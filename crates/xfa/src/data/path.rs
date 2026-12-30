use super::{DataNode, DataPath, Field, GlobalName, MAX_DEPTH, MAX_NODES, Node, SomIndices, Template, Ui, XFA_DATA_NS};

fn to_node(n: crate::xml::Node, depth: usize) -> DataNode {
    let name = n.tag_name().name().to_string();
    let children: Vec<DataNode> =
        if depth < MAX_DEPTH { n.children().filter(|c| c.is_element()).map(|c| to_node(c, depth + 1)).collect() } else { Vec::new() };
    // The text of a leaf is its value (its text nodes: a comment is not part of it); a
    // container's own text is whitespace.
    let text = if children.is_empty() { n.children().filter(|c| c.is_text()).filter_map(|c| c.text()).collect::<String>() } else { String::new() };
    let group = n.attribute((XFA_DATA_NS, "dataNode")) == Some("dataGroup");
    let mixed = !children.is_empty() && n.children().any(|c| c.is_text() && c.text().is_some_and(|t| !t.trim().is_empty()));
    DataNode { name, text, children, group, mixed }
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
    som_segments(som).filter_map(path_step).map(|(name, index)| (name.replace("\\.", "."), index)).collect()
}

/// The name and index of a SOM segment; `None` for one without a data node.
fn path_step(segment: &str) -> Option<(&str, usize)> {
    let segment = segment.trim();
    if segment.is_empty() || segment.starts_with('#') || segment.starts_with('$') {
        return None;
    }
    let (name, index) = match segment.split_once('[') {
        Some((name, rest)) => (name, rest.trim_end_matches(']').parse::<usize>().unwrap_or(0)),
        None => (segment, 0),
    };
    Some((name, index.min(100_000)))
}

/// The segments of a SOM expression. A name may hold dots, so in one with indexes a segment ends
/// at `]`; a static form's field names write such a dot `\.`.
pub(crate) fn som_segments(som: &str) -> impl Iterator<Item = &str> {
    let (indexed, mut before) = (som.contains('['), ' ');
    som.split(move |c: char| {
        let ends = c == '.' && if indexed { before == ']' } else { before != '\\' };
        before = c;
        ends
    })
}

/// The SOM expression of the container of the object at `som`; `None` for one at the top.
pub fn som_parent(som: &str) -> Option<&str> {
    som.strip_suffix(som_segments(som).last()?)?.strip_suffix('.')
}

/// The name of the object at `som`, as written there. Objects bound to one node have one name.
pub fn som_name(som: &str) -> &str {
    som_segments(som).last().and_then(path_step).map_or("", |(name, _)| name)
}

/// The data path the object at `som` binds to: [`som_to_path`] without the areas on the way.
/// An area is a named container in the form, so it is part of SOM expressions, but only
/// subforms, exclusion groups and fields are data scopes: what an area holds binds under the
/// area's parent, as Adobe's viewers write it. The template tells which segments are areas;
/// segments it doesn't have (page-set objects, or a SOM from another template) are kept.
pub fn data_path(tpl: &Template, som: &str) -> DataPath {
    scoped_path(tpl, som_to_path(som))
}

/// [`data_path`] of the object a SOM expression names by these `segments`.
fn scoped_path(tpl: &Template, segments: DataPath) -> DataPath {
    let mut out = DataPath::new();
    // The template children the next segment is looked up in; `None` until the root matched,
    // and again once a segment is not a container the template has.
    let mut level: Option<&[Node]> = None;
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
    let shared = target.is_some_and(|n| matches!(n, Node::Field(f) if f.data_shared) || n.binds_global());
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
                Node::ExclGroup(g) => g.global,
                Node::Draw(_) => false,
            })
    }
    !tpl.global_names.is_empty()
        || any(&tpl.root.children, 0)
        || tpl.root.page_set.as_ref().is_some_and(|ps| ps.areas.iter().any(|a| any(&a.items, 0)))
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

/// What the field or exclusion group at `som` binds shared, as [`binds_shared_data`] finds it:
/// `None` when it does not; else `Some(reference)`, the text of its explicit data reference
/// (`None` for a bind that is only `match="global"`, kept as written and not resolved). Fields
/// share a data node only when their data paths and these references are equal.
pub fn shared_bind(tpl: &Template, som: &str) -> Option<Option<String>> {
    match value_object(tpl, som)? {
        Node::Field(f) if f.data_shared => Some(f.data_ref.clone()),
        n => n.binds_global().then_some(None),
    }
}

/// [`shared_bind`] for an object bound to the node at `path` ([`bound_path`]): one that binds to
/// a global value by its own path shares it too, whatever its bind.
pub fn shared_bind_at(tpl: &Template, som: &str, path: &DataPath) -> Option<Option<String>> {
    let global = is_global_node(tpl, path);
    // Every object of such a name binds the same way: no need to look this one up.
    if global && path.last().and_then(|(name, _)| tpl.global_names.get(name)).is_some_and(|n| n.always) {
        return Some(None);
    }
    shared_bind(tpl, som).or_else(|| global.then_some(None))
}

/// The data path the object at `som` binds to in `data`: its own ([`data_path`]), or, for a field
/// or exclusion group with `match="global"` that finds no node there, the global value of its
/// name (XFA 3.3 pp. 176, 246). Every such copy finds the same node, and with no data yet they
/// all take the one the first value written makes. A node without a value gives way to
/// [`earlier_value`].
pub fn bound_path(tpl: &Template, data: Option<&DataNode>, som: &str) -> DataPath {
    or_earlier(data, own_node(tpl, data, som), earlier_node(tpl, som))
}

/// `own`, or the `earlier` node ([`earlier_node`]) when only that one has a value.
pub(crate) fn or_earlier(data: Option<&DataNode>, own: DataPath, earlier: Option<DataPath>) -> DataPath {
    let Some(data) = data else { return own };
    earlier.filter(|path| has_value(data, path) && !has_value(data, &own)).unwrap_or(own)
}

fn has_value(data: &DataNode, path: &DataPath) -> bool {
    data.value_at(path).is_some_and(|value| !value.trim().is_empty())
}

/// The node PdfCraft used to keep the value at `som` in and read it from ([`earlier_path`]), if
/// it is no other object's.
pub(crate) fn earlier_node(tpl: &Template, som: &str) -> Option<DataPath> {
    if tpl.bound_names.is_empty() || !was_written_elsewhere(som) {
        return None;
    }
    let path = earlier_path(tpl, som);
    let names: Vec<String> = path.iter().map(|(name, _)| name.clone()).collect();
    (!is_bound(tpl, &names)).then_some(path)
}

/// [`earlier_node`] if it has a value.
pub(super) fn earlier_value(tpl: &Template, data: &DataNode, som: &str) -> Option<DataPath> {
    earlier_node(tpl, som).filter(|path| has_value(data, path))
}

/// [`bound_path`] by the name of the object at `som` alone: the node its value belongs in.
pub(super) fn own_node(tpl: &Template, data: Option<&DataNode>, som: &str) -> DataPath {
    let own = data_path(tpl, som);
    let globals = global_nodes_of(tpl, som, &own);
    settle(data, own, &globals)
}

/// Whether PdfCraft used to write the value at `som` elsewhere ([`earlier_nodes`]): a name on the
/// way holds a dot or a letter outside ASCII.
pub(super) fn was_written_elsewhere(som: &str) -> bool {
    som_segments(som).filter_map(path_step).any(|(name, _)| name.contains('.') || !name.is_ascii())
}

/// Where PdfCraft used to look for the value at `som`: a name was split at its dots.
pub(crate) fn earlier_path(tpl: &Template, som: &str) -> DataPath {
    scoped_path(tpl, som.split('.').filter_map(path_step).map(|(name, index)| (name.to_string(), index)).collect())
}

/// The nodes where PdfCraft used to write the value at `som`, those whose value `is_wanted`: at
/// its [`earlier_path`] with the names in ASCII, from the first one that changes in every node so
/// named, as each save added one. None where another object binds.
pub(super) fn earlier_nodes(tpl: &Template, data: &DataNode, som: &str, is_wanted: impl Fn(&str) -> bool) -> Vec<DataPath> {
    let mut found = earlier_path(tpl, som);
    let mut names: Vec<String> = found.iter().map(|(name, _)| super::build::ascii_name(name)).collect();
    if is_bound(tpl, &names) {
        return Vec::new();
    }
    let same = found.iter().zip(&names).take_while(|((name, _), written)| name == *written).count();
    found.truncate(same);
    let Some(node) = data.get(&found) else { return Vec::new() };
    let holds = |path: &DataPath| node.value_at(path).as_deref().is_some_and(&is_wanted);
    node.paths_named(&names.split_off(same), usize::MAX).into_iter().filter(holds).map(|path| [found.clone(), path].concat()).collect()
}

/// Whether an object of the template is bound to the nodes with these `names`, or may be.
fn is_bound(tpl: &Template, names: &[String]) -> bool {
    (0..names.len()).any(|i| names.get(i..).is_some_and(|end| tpl.bound_names.contains(end)))
}

/// [`Template::bound_names`].
pub(crate) fn bound_names(tpl: &Template) -> std::collections::BTreeSet<Vec<String>> {
    let objects = objects_with_som(tpl);
    let mut out = std::collections::BTreeSet::new();
    if !objects.iter().any(|(som, _)| was_written_elsewhere(som)) {
        return out;
    }
    for (som, object) in &objects {
        let own = data_path(tpl, som);
        let globals = global_nodes_of(tpl, som, &own);
        out.extend(std::iter::once(own).chain(globals).map(|path| path.into_iter().map(|(name, _)| name).collect()));
        // A reference is not resolved: whatever ends in its names may be meant.
        if let Node::Field(f) = object
            && let Some(reference) = &f.data_ref
        {
            out.insert(som_to_path(reference).into_iter().map(|(name, _)| name).collect());
        }
    }
    out
}

/// The node an object binds to: `own` when `data` has it or it has no `globals`
/// ([`global_nodes_of`]), else the first of them that holds a value, else the first, which a
/// write makes. A data group of the name is no value: the object keeps to its `own` path then.
pub(crate) fn settle(data: Option<&DataNode>, own: DataPath, globals: &[DataPath]) -> DataPath {
    let Some(first) = globals.first() else { return own };
    let at = |path: &DataPath| data.and_then(|d| d.get(path));
    if at(&own).is_some() {
        return own;
    }
    match globals.iter().find(|p| at(p).is_some_and(DataNode::can_hold_value)) {
        Some(found) => found.clone(),
        None if at(first).is_some() => own,
        None => first.clone(),
    }
}

/// Where the global values the object at `som` may bind to are, if it is a field or exclusion
/// group with `match="global"`; none for anything else. `own`: its [`data_path`].
pub(crate) fn global_nodes_of(tpl: &Template, som: &str, own: &DataPath) -> Vec<DataPath> {
    let Some((name, _)) = own.last() else { return Vec::new() };
    // Only a name some other field or group binds otherwise is looked up in the template.
    let global = tpl.global_names.get(name).is_some_and(|n| n.always || value_object(tpl, som).is_some_and(Node::binds_global));
    if global { global_nodes(tpl, name) } else { Vec::new() }
}

/// The nodes a global value called `name` may have: under the record (the root subform's node),
/// and beside it, outside the record.
fn global_nodes(tpl: &Template, name: &str) -> Vec<DataPath> {
    let mut in_record = tpl.root.common.name.as_ref().map(|root| data_path(tpl, &format!("{root}[0]"))).unwrap_or_default();
    in_record.push((name.to_string(), 0));
    vec![in_record, vec![(name.to_string(), 0)]]
}

/// Whether `path` is the node of a global value ([`global_nodes_of`]), which fields all over the
/// form may be bound to.
pub fn is_global_node(tpl: &Template, path: &DataPath) -> bool {
    path.last().is_some_and(|(name, _)| tpl.global_names.contains_key(name) && global_nodes(tpl, name).contains(path))
}

/// The on items of the check boxes bound to the global value at `path`, when they differ: the
/// boxes are then a choice between their items (Male or Female), and the value says which is on.
pub(super) fn choice_at<'a>(tpl: &'a Template, path: &DataPath) -> Option<&'a std::collections::BTreeSet<String>> {
    let (name, _) = path.last()?;
    let items = &tpl.global_names.get(name)?.items;
    (items.len() > 1 && is_global_node(tpl, path)).then_some(items)
}

/// Whether check boxes bound to the global value at `path` are a choice between their items.
pub fn is_choice(tpl: &Template, path: &DataPath) -> bool {
    choice_at(tpl, path).is_some()
}

/// The objects of one name that share its global value, for [`global_names`].
#[derive(Default)]
struct SharingObjects {
    /// Whether every object of the name binds global.
    always: bool,
    passwords: usize,
    others: usize,
    /// Whether an object whose value is elsewhere ([`Node::binds_elsewhere`]) has the node's name.
    has_stranger: bool,
    /// The on items of the global check boxes.
    items: std::collections::BTreeSet<String>,
}

impl SharingObjects {
    fn add(&mut self, object: &Node, is_global: bool) {
        self.has_stranger |= object.binds_elsewhere();
        let Node::Field(f) = object else {
            self.others += 1;
            return;
        };
        *if f.ui == Ui::PasswordEdit { &mut self.passwords } else { &mut self.others } += 1;
        if is_global && f.ui == Ui::CheckButton {
            self.items.insert(f.items.first().map(|on| on.trim().to_string()).unwrap_or_default());
        }
    }

    /// Not when a password would show in another field, nor when a field with other data would
    /// write that to the node.
    fn may_share(&self) -> bool {
        !self.has_stranger && (self.passwords == 0 || self.others == 0)
    }
}

/// [`Template::global_names`]. Left out, so that its objects bind as if they weren't global, is a
/// name whose objects can't share one value ([`SharingObjects::may_share`]), or that the record
/// holds a subform's data group under.
pub(crate) fn global_names(tpl: &Template) -> std::collections::BTreeMap<String, GlobalName> {
    let mut in_record = std::collections::HashMap::new();
    collect_named(&tpl.root.children, 0, &mut in_record);
    let is_group = |name: &str| matches!(in_record.get(name), Some(Node::Subform(_)));
    let objects = objects_with_som(tpl);
    let mut names = std::collections::BTreeMap::new();
    for name in objects.iter().filter(|(_, object)| object.binds_global()).filter_map(|(_, object)| object.common().name.as_deref()) {
        names.entry(name).or_insert_with(|| SharingObjects { always: true, ..Default::default() });
    }
    names.retain(|name, _| !is_group(name));
    for (som, object) in &objects {
        let Some((name, found)) = object.common().name.as_deref().and_then(|name| Some((name, names.get_mut(name)?))) else { continue };
        let is_global = object.binds_global();
        found.always &= is_global;
        if is_global || global_nodes(tpl, name).contains(&data_path(tpl, som)) {
            found.add(object, is_global);
        }
    }
    names.retain(|_, found| found.may_share());
    names.into_iter().map(|(name, found)| (name.to_string(), GlobalName { always: found.always, items: found.items })).collect()
}

/// The template object at `som`, in the form's own content or in a page area.
fn value_object<'a>(tpl: &'a Template, som: &str) -> Option<&'a Node> {
    page_area_object(tpl, &som_to_path(som)).unwrap_or_else(|| template_object(tpl, som))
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

/// What [`named`] finds among `nodes` for each name, in one pass.
fn collect_named<'a>(nodes: &'a [Node], depth: usize, found: &mut std::collections::HashMap<&'a str, &'a Node>) {
    if depth > MAX_DEPTH {
        return;
    }
    for n in nodes {
        if let Some(name) = n.common().name.as_deref() {
            found.entry(name).or_insert(n);
        }
    }
    for n in nodes {
        match n {
            Node::Subform(sf) if sf.common.name.is_none() => collect_named(&sf.children, depth + 1, found),
            Node::Area(a) if a.common.name.is_none() => collect_named(&a.children, depth + 1, found),
            _ => {}
        }
    }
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
    let objects = objects_with_som(tpl).into_iter();
    objects.filter_map(|(som, n)| if let Node::Field(f) = n { Some((som, &**f)) } else { None }).collect()
}

/// [`fields_with_som`] with the exclusion groups, whose buttons are left out.
fn objects_with_som(tpl: &Template) -> Vec<(String, &Node)> {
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
