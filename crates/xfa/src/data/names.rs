//! Template ownership of data names, independent of which widget was edited.
//! An area contributes its children to the containing data scope. Repeated
//! instances share the same binding rules.
use super::build::xml_name;
use super::merge::legacy_name;
use super::{DataNode, HashMap, Node, Template};

#[derive(Default)]
pub(super) struct Names {
    children: HashMap<String, Names>,
    // None when two canonical names have the same old spelling.
    aliases: HashMap<String, Option<String>>,
    // The old spelling shared by every template binding for this canonical name.
    pub(super) legacy: Option<String>,
    occurrences: usize,
}

impl Names {
    pub(super) fn from_template(tpl: &Template) -> Self {
        let mut root = Self::default();
        root.add(tpl.root.common.name.as_ref(), 1).walk(&tpl.root.children);
        if let Some(pages) = &tpl.root.page_set {
            for area in &pages.areas {
                root.add(area.name.as_ref(), usize::MAX).walk(&area.items);
            }
        }
        root
    }

    fn add(&mut self, name: Option<&String>, occurrences: usize) -> &mut Self {
        let Some(raw) = name else { return self };
        let name = xml_name(raw);
        let legacy = legacy_name(&name, Some(raw));
        if let Some(old) = &legacy {
            self.aliases
                .entry(old.clone())
                .and_modify(|owner| {
                    if owner.as_ref() != Some(&name) {
                        *owner = None;
                    }
                })
                .or_insert_with(|| Some(name.clone()));
        }
        let node = self
            .children
            .entry(name)
            .and_modify(|node| {
                if node.legacy != legacy {
                    node.legacy = None;
                }
            })
            .or_insert_with(|| Self { legacy, ..Self::default() });
        node.occurrences = node.occurrences.saturating_add(occurrences);
        node
    }

    fn walk(&mut self, nodes: &[Node]) {
        for node in nodes {
            match node {
                Node::Area(area) => self.walk(&area.children),
                Node::Subform(sf) => self.add(sf.common.name.as_ref(), sf.occur.max.unwrap_or(usize::MAX)).walk(&sf.children),
                Node::ExclGroup(group) => {
                    let group_scope = self.add(group.common.name.as_ref(), 1);
                    for field in &group.fields {
                        group_scope.add(field.common.name.as_ref(), 1);
                    }
                }
                _ => {
                    self.add(node.common().name.as_ref(), 1);
                }
            }
        }
    }

    pub(super) fn child(&self, name: &str) -> Option<&Self> {
        self.children.get(name)
    }

    pub(super) fn allows(&self, old: &str, current: &str) -> bool {
        !self.children.contains_key(old) && self.aliases.get(old).is_none_or(|owner| owner.as_deref() == Some(current))
    }

    fn repair_data(&self, node: &mut DataNode) {
        // Prefer the canonical siblings. The old writer could append missing
        // occurrences after them, but an old value before them may be stale.
        let mut groups = HashMap::<String, (usize, usize)>::new();
        let mut first_legacy = HashMap::new();
        if !self.aliases.is_empty() {
            for (i, child) in node.children.iter().enumerate() {
                if self.aliases.contains_key(&child.name) {
                    first_legacy.entry(child.name.clone()).or_insert(i);
                }
                if self.children.contains_key(&child.name) {
                    let group = groups.entry(child.name.clone()).or_default();
                    group.0 += 1;
                    group.1 = i;
                }
            }
        }
        for child in &mut node.children {
            if let Some(Some(name)) = self.aliases.get(&child.name)
                && !self.children.contains_key(&child.name)
                && let Some(scope) = self.child(name)
                && scope.legacy.as_ref() == Some(&child.name)
            {
                let (have, last) = groups.entry(name.clone()).or_insert((0, 0));
                if *have == 0 || (*have < scope.occurrences && first_legacy.get(&child.name).is_some_and(|first| *last <= *first)) {
                    child.name.clone_from(name);
                    *have += 1;
                }
            }
            if let Some(scope) = self.child(&child.name) {
                scope.repair_data(child);
            }
        }
    }
}

pub(crate) fn template_data(xdp: &str, tpl: &Template) -> Option<DataNode> {
    let mut data = super::parse_datasets(xdp)?;
    if !xdp.is_ascii() || xdp.contains("&#") {
        Names::from_template(tpl).repair_data(&mut data);
    }
    Some(data)
}
