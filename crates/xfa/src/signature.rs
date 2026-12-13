//! Effective field scopes of PDF signature widgets in XFA templates.

use std::collections::{HashMap, HashSet};

use crate::XfaError;
use crate::data::DataNode;
use crate::model::Template;
use crate::script::{FormNode, NodeKind, form_tree_for_manifest};
use crate::xml::{Document, Node, ParsingOptions};

/// How a signature manifest selects its fields.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ManifestAction {
    Include,
    Exclude,
    All,
}

/// One XFA signature widget's effective field scope, keyed by its generated SOM path.
/// A PDF signature widget without a manifest covers all fields by default.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignatureManifest {
    pub signature_field: String,
    pub action: ManifestAction,
    pub refs: Vec<String>,
    /// A PDF1.6 MDP+ signature has an explicit manifest; PDF1.3 without one covers the form.
    pub explicit: bool,
    /// Certification permissions requested by `<filter><mdp>` for an author signature.
    pub certify: Option<u8>,
    /// The independent document-wide lock seed value, if required by the template.
    pub lock_document: Option<bool>,
}

const MAX_MANIFESTS: usize = 256;
const MAX_REFS: usize = 20_000;
const MAX_SOM_BYTES: usize = 4_096;
const MAX_DEPTH: usize = 64;
const MAX_MATCH_WORK: usize = 8_000_000;
const MAX_MATCH_BYTES: usize = 4 << 20;

fn child<'a>(node: Node<'a>, name: &str) -> Option<Node<'a>> {
    node.children().find(|c| c.is_element() && c.tag_name().name() == name)
}

fn ref_text(node: Node<'_>) -> Option<String> {
    let mut value = String::new();
    for text in node.children().filter_map(|c| c.text()) {
        if value.len().saturating_add(text.len()) > MAX_SOM_BYTES {
            return None;
        }
        value.push_str(text);
    }
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_string())
}

/// The SOM path used by generated PdfCraft fields. XFA references may start at the XDP/template
/// root and pass through unnamed class nodes; those nodes do not appear in `/PCSom`.
pub fn canonical_som(path: &str) -> String {
    let path = path.trim();
    let path = path.strip_prefix("xfa[0].template[0].").or_else(|| path.strip_prefix("$template.")).unwrap_or(path);
    canonical_som_steps(path)
}

fn canonical_som_steps(path: &str) -> String {
    let mut result = String::new();
    let mut dots = 0usize;
    for step in path.split('.') {
        if step.is_empty() {
            dots += 1;
            continue;
        }
        let class = step.split_once('[').map_or(step, |(name, _)| name);
        if matches!(class, "#subform" | "#subformSet" | "#area" | "#pageSet" | "#pageArea") {
            continue;
        }
        if dots > 0 {
            result.push_str(if dots > 1 { ".." } else { "." });
        }
        result.push_str(step);
        dots = 1;
    }
    result
}

fn manifest_of(field: Node<'_>, som: &str) -> Result<Option<SignatureManifest>, XfaError> {
    let Some(signature) = child(field, "ui").and_then(|ui| child(ui, "signature")) else { return Ok(None) };
    let pdf16 = match signature.attribute("type").unwrap_or("PDF1.3") {
        "PDF1.3" => false,
        "PDF1.6" => true,
        other => return Err(XfaError::Malformed(format!("unsupported PDF signature type {other:?} at {som}"))),
    };
    let filter = child(signature, "filter");
    if !pdf16 && (filter.is_some() || child(signature, "manifest").is_some()) {
        return Err(XfaError::Malformed(format!("a PDF1.3 signature cannot carry a manifest or filter at {som}")));
    }
    let mdp = filter.and_then(|filter| child(filter, "mdp"));
    let certify = match mdp.and_then(|mdp| mdp.attribute("signatureType")) {
        Some("author") => {
            let permission = mdp.and_then(|mdp| mdp.attribute("permissions")).unwrap_or("2");
            Some(
                permission
                    .parse::<u8>()
                    .ok()
                    .filter(|p| (1..=3).contains(p))
                    .ok_or_else(|| XfaError::Malformed(format!("invalid MDP permissions at {som}")))?,
            )
        }
        Some("filler") | None => None,
        Some(other) => return Err(XfaError::Malformed(format!("invalid MDP signatureType {other:?} at {som}"))),
    };
    let lock_document = match filter.and_then(|filter| child(filter, "lockDocument")) {
        Some(lock) if lock.attribute("type") == Some("required") => match lock.text().map(str::trim) {
            Some("0") => Some(true),
            Some("1") => Some(false),
            Some("auto" | "") | None => None,
            _ => return Err(XfaError::Malformed(format!("invalid required lockDocument value at {som}"))),
        },
        _ => None,
    };
    let Some(manifest) = child(signature, "manifest") else {
        return Ok(Some(SignatureManifest {
            signature_field: som.to_string(),
            action: ManifestAction::All,
            refs: Vec::new(),
            explicit: false,
            certify,
            lock_document,
        }));
    };
    let action = match manifest.attribute("action").unwrap_or("include") {
        "include" => ManifestAction::Include,
        "exclude" => ManifestAction::Exclude,
        "all" => ManifestAction::All,
        other => return Err(XfaError::Malformed(format!("invalid manifest action {other:?} at {som}"))),
    };
    let mut refs = Vec::new();
    for entry in manifest.children().filter(|c| c.is_element() && c.tag_name().name() == "ref") {
        if refs.len() == MAX_REFS {
            return Err(XfaError::TooLarge(format!("the manifest at {som} has more than {MAX_REFS} references")));
        }
        refs.push(ref_text(entry).ok_or_else(|| XfaError::Malformed(format!("an empty or oversized manifest reference at {som}")))?);
    }
    Ok(Some(SignatureManifest { signature_field: som.to_string(), action, refs, explicit: true, certify, lock_document }))
}

fn walk(node: Node<'_>, prefix: &str, depth: usize, out: &mut Vec<SignatureManifest>) -> Result<(), XfaError> {
    if depth > MAX_DEPTH {
        return Err(XfaError::TooLarge("the signature manifest tree exceeds its limit".into()));
    }
    let mut seen: HashMap<&str, usize> = HashMap::new();
    for c in node.children().filter(Node::is_element) {
        let tag = c.tag_name().name();
        if tag == "proto" || tag == "variables" {
            continue;
        }
        let container = matches!(tag, "subform" | "subformSet" | "area" | "exclGroup" | "field" | "draw" | "pageArea" | "pageSet");
        if !container {
            continue;
        }
        let name = c.attribute("name");
        let index = name.map_or(0, |name| {
            let n = seen.entry(name).or_insert(0);
            let i = *n;
            *n += 1;
            i
        });
        let som = match name {
            Some(name) if !prefix.is_empty() => format!("{prefix}.{name}[{index}]"),
            Some(name) => format!("{name}[{index}]"),
            None => prefix.to_string(),
        };
        if tag == "field" {
            let som = if name.is_some() {
                som
            } else if prefix.is_empty() {
                "field[0]".into()
            } else {
                format!("{prefix}.field[0]")
            };
            if let Some(manifest) = manifest_of(c, &som)? {
                if out.len() >= MAX_MANIFESTS {
                    return Err(XfaError::TooLarge("the signature manifest tree exceeds its limit".into()));
                }
                out.push(manifest);
            }
        } else {
            walk(c, &som, depth + 1, out)?;
        }
    }
    Ok(())
}

/// Parse the effective scopes of PDF signature widgets from an XDP or template packet.
/// A widget without a manifest covers all fields. Prototypes are expanded first, so
/// `<manifest use="#id">` inherits the refs of a manifest under `<variables>`.
pub fn signature_manifests(xml: &str) -> Result<Vec<SignatureManifest>, XfaError> {
    if xml.len() > crate::packets::MAX_TEMPLATE_TEXT {
        return Err(XfaError::TooLarge("the XFA template is too large to read its signature manifests".into()));
    }
    if crate::xml_nesting_depth(xml) > crate::MAX_XML_DEPTH {
        return Err(XfaError::Malformed("the XFA template is too deeply nested to read its signature manifests".into()));
    }
    let opts = || ParsingOptions { allow_dtd: false, nodes_limit: 2_000_000 };
    let parsed = Document::parse_with_options(xml, opts()).map_err(XfaError::Malformed)?;
    let root = parsed.root_element();
    let is_template = |node: &Node<'_>| {
        node.is_element()
            && node.tag_name().name() == "template"
            && (node.tag_name().namespace().is_some_and(|ns| ns.contains("xfa-template")) || child(*node, "subform").is_some())
    };
    let template = if is_template(&root) { root } else { root.children().find(is_template).ok_or(XfaError::NotXfa)? };
    let (expanded, warnings) = crate::proto::expand(template);
    if !warnings.is_empty()
        && template.descendants().any(|node| {
            node.is_element()
                && matches!(node.tag_name().name(), "signature" | "manifest" | "mdp" | "filter")
                && (node.attribute("use").is_some() || node.attribute("usehref").is_some())
        })
    {
        return Err(XfaError::Malformed(format!("signature prototype could not be resolved: {}", warnings.join("; "))));
    }
    let expanded_doc;
    let template = match expanded.as_deref().map(|s| Document::parse_with_options(s, opts())) {
        Some(Ok(doc)) => {
            expanded_doc = doc;
            expanded_doc.root_element()
        }
        Some(Err(e)) => return Err(XfaError::Malformed(format!("expanded signature template: {e}"))),
        None => template,
    };
    let mut out = Vec::new();
    walk(template, "", 0, &mut out)?;
    Ok(out)
}

/// Match an AcroForm signature name to the template declaration of its XFA instance.
/// Relative manifest references resolve from the actual instance, not the template path.
pub fn signature_manifest_for_field(
    xml: &str,
    template: &Template,
    names: &HashMap<String, String>,
    field: &str,
) -> Result<Option<SignatureManifest>, XfaError> {
    if !xml.contains("<signature") && !xml.contains(":signature") {
        return Ok(None);
    }
    let mut widgets = names.iter().filter(|(_, name)| name.as_str() == field).map(|(som, _)| som.as_str());
    let widget = widgets.next().unwrap_or(field);
    let ambiguous = || XfaError::Malformed(format!("several XFA widgets match signature field {field:?}"));
    if widgets.next().is_some() {
        return Err(ambiguous());
    }
    let som = canonical_som(widget);
    if [widget, som.as_str()].into_iter().any(|path| names.get(path).is_some_and(|mapped| mapped != field)) {
        return Ok(None);
    }
    let mut manifests = signature_manifests(xml)?;
    let mut exact = manifests.iter().enumerate().filter(|(_, manifest)| manifest.signature_field == som);
    if let Some((index, _)) = exact.next() {
        if exact.next().is_some() {
            return Err(ambiguous());
        }
        return Ok(Some(manifests.swap_remove(index)));
    }
    let Some(node) = crate::data::template_object(template, &som) else { return Ok(None) };
    let mut matches = manifests
        .into_iter()
        .filter(|manifest| crate::data::template_object(template, &manifest.signature_field).is_some_and(|declared| std::ptr::eq(declared, node)));
    let Some(mut manifest) = matches.next() else { return Ok(None) };
    if matches.next().is_some() {
        return Err(ambiguous());
    }
    manifest.signature_field = som;
    Ok(Some(manifest))
}

/// The field and non-field paths available to an XFA PDF signature manifest.
#[derive(Default)]
pub struct ManifestCandidates {
    /// Field paths to consider for lock policies, including generated PDF widgets.
    pub fields: Vec<String>,
    /// Live nodes that may resolve a SOM reference but are skipped in a PDF manifest.
    non_fields: HashSet<String>,
    /// A named PDF radio field owns the value of all its button widgets.
    radio_groups: HashMap<String, String>,
    /// The true parents and class occurrences before transparent SOM nodes are flattened.
    class_nodes: Vec<ManifestNode>,
}

struct ManifestNode {
    parent: Option<usize>,
    som: String,
    named: bool,
    class: &'static str,
    occurrence: usize,
    field: bool,
}

impl ManifestNode {
    fn name_step(&self) -> &str {
        self.som.rsplit('.').next().unwrap_or_default()
    }
}

fn node_class(node: &FormNode) -> &'static str {
    node.som_class.unwrap_or(match node.kind {
        Some(NodeKind::Subform) => "#subform",
        Some(NodeKind::Area) => "#area",
        Some(NodeKind::Field) => "#field",
        Some(NodeKind::Draw) => "#draw",
        Some(NodeKind::ExclGroup) => "#exclGroup",
        None => "",
    })
}

/// Collect the instantiated nodes and generated PDF widget paths in the signature's scope.
/// The live form applies repeat counts and data binding. A truncated walk cannot define a safe scope.
pub fn manifest_candidates(
    template: &Template,
    data: Option<&DataNode>,
    widget_names: &HashMap<String, String>,
) -> Result<ManifestCandidates, XfaError> {
    let live = form_tree_for_manifest(template, data, widget_names);
    if live.truncated {
        return Err(XfaError::TooLarge("the live XFA form is too large to resolve signature references".into()));
    }
    let mut out = ManifestCandidates::default();
    let mut pending: Vec<(FormNode, Option<usize>, usize)> = vec![(live.root, None, 0)];
    while let Some((node, parent, occurrence)) = pending.pop() {
        let parent_node = parent.and_then(|index| out.class_nodes.get(index));
        let field = node.kind == Some(NodeKind::Field) || widget_names.contains_key(&node.som);
        let named = !node.som.is_empty() && parent_node.is_none_or(|parent| parent.som != node.som);
        let class = node_class(&node);
        let index = out.class_nodes.len();
        out.class_nodes.push(ManifestNode { parent, som: node.som.clone(), named, class, occurrence, field: named && field });
        match node.kind {
            Some(NodeKind::Field) => out.fields.push(node.som.clone()),
            Some(NodeKind::ExclGroup) if widget_names.contains_key(&node.som) => {
                for button in &node.children {
                    out.radio_groups.insert(button.som.clone(), node.som.clone());
                }
            }
            Some(_) if named => {
                out.non_fields.insert(node.som.clone());
            }
            _ => {}
        }
        let page_set = (parent.is_none() && template.root.page_set.is_some()).then(|| {
            let page_set = out.class_nodes.len();
            out.class_nodes.push(ManifestNode { parent: Some(index), som: node.som, named: false, class: "#pageSet", occurrence: 0, field: false });
            page_set
        });
        let mut next_occurrence = HashMap::new();
        let start = pending.len();
        for child in node.children {
            let class = node_class(&child);
            let occurrence = next_occurrence.entry(class).or_insert(0);
            let parent = if class == "#pageArea" { page_set } else { Some(index) };
            pending.push((child, parent, *occurrence));
            *occurrence += 1;
        }
        pending[start..].reverse();
    }
    let fields: HashSet<_> = out.fields.iter().collect();
    out.non_fields.retain(|som| !fields.contains(som));
    let extra: Vec<_> = widget_names.keys().filter(|som| !fields.contains(som)).cloned().collect();
    out.fields.extend(extra);
    Ok(out)
}

fn step_matches(pattern: &str, value: &str, inferred: Option<&str>) -> bool {
    let (name, index) = pattern.split_once('[').map_or((pattern, None), |(name, rest)| (name, rest.strip_suffix(']')));
    let (actual, actual_index) = value.split_once('[').map_or((value, None), |(name, rest)| (name, rest.strip_suffix(']')));
    let inferred = inferred.and_then(|step| {
        let (ancestor, index) = step.split_once('[')?;
        (name == ancestor).then(|| index.strip_suffix(']')).flatten()
    });
    let index = index.or(inferred).unwrap_or("0");
    (name == "*" || name == actual) && (index == "*" || Some(index) == actual_index)
}

fn supported_pattern(path: &str) -> bool {
    let path = path.strip_prefix("..").unwrap_or(path);
    if path.is_empty() {
        return false;
    }
    for step in path.split('.') {
        if step.is_empty() {
            continue; // the separator is a descendant search (`..`)
        }
        let (name, index) = match step.split_once('[') {
            Some((name, rest)) => {
                let Some(index) = rest.strip_suffix(']') else { return false };
                if index != "*" && (index.is_empty() || !index.bytes().all(|byte| byte.is_ascii_digit())) {
                    return false;
                }
                (name, Some(index))
            }
            None => (step, None),
        };
        let class = matches!(name, "#subform" | "#subformSet" | "#area" | "#pageSet" | "#pageArea");
        if name.is_empty()
            || (!class && name.contains('#'))
            || name.chars().any(|c| matches!(c, '$' | '/' | '@' | '(' | ')' | '[' | ']'))
            || index.is_none() && step.contains(']')
        {
            return false;
        }
    }
    !path.starts_with('.') && !path.ends_with('.') && !path.contains("...")
}

/// Match a reference's steps against one node path. A double dot permits descendant search;
/// a single dot requires the next direct child. The node itself must be the final match.
fn matches_steps(steps: &[(bool, &str)], path: &[&str], ancestors: &[&str], work: &mut usize) -> Result<bool, XfaError> {
    if steps.len() > path.len() {
        return Ok(false);
    }
    // Each step visits the path once. Tracking the reachable prefixes avoids backtracking
    // through every combination when the reference contains several descendant searches.
    *work = work.saturating_add(steps.len().saturating_mul(path.len()));
    if *work > MAX_MATCH_WORK {
        return Err(XfaError::TooLarge("the signature manifest needs too many node comparisons".into()));
    }
    let mut reachable = vec![false; path.len() + 1];
    reachable[0] = true;
    let mut next = vec![false; reachable.len()];
    for &(descendant, step) in steps {
        let mut earlier = false;
        let mut on_ancestor_path = true;
        for (index, ((&previous, part), matched)) in reachable.iter().zip(path).zip(next.iter_mut().skip(1)).enumerate() {
            earlier = previous || (descendant && earlier);
            let ancestor = ancestors.get(index).copied().filter(|_| on_ancestor_path);
            *matched = earlier && step_matches(step, part, ancestor);
            on_ancestor_path = ancestor == Some(*part);
        }
        std::mem::swap(&mut reachable, &mut next);
        if let Some(first) = reachable.first_mut() {
            *first = false;
        }
    }
    Ok(reachable.last().copied().unwrap_or(false))
}

// Match explicit class steps against the true ancestors rather than the flattened PDF SOM.
fn matches_class_steps(
    steps: &[(bool, &str)],
    nodes: &[ManifestNode],
    index: usize,
    scope: &[&str],
    ancestors: &[&str],
    work: &mut usize,
) -> Result<bool, XfaError> {
    let mut path = Vec::new();
    let mut current = Some(index);
    while let Some(i) = current {
        if nodes[i].som.len() > MAX_SOM_BYTES {
            return Err(XfaError::TooLarge("a node path is too long to resolve the signature manifest".into()));
        }
        path.push(&nodes[i]);
        current = nodes[i].parent;
    }
    *work = work.saturating_add((steps.len() + 1).saturating_mul(path.len()));
    if *work > MAX_MATCH_WORK {
        return Err(XfaError::TooLarge("the signature manifest needs too many node comparisons".into()));
    }
    path.reverse();
    let mut prefix = path.iter().enumerate().filter(|(_, node)| node.named);
    let mut start = 0;
    for ancestor in scope {
        let Some((i, node)) = prefix.next() else { return Ok(false) };
        if node.name_step() != *ancestor {
            return Ok(false);
        }
        start = i + 1;
    }
    let path = &path[start..];
    let mut reachable = vec![false; path.len() + 1];
    reachable[0] = true;
    let mut next = vec![false; reachable.len()];
    for &(descendant, step) in steps {
        let class_step = step.starts_with('#');
        let class_pattern = step.split_once('[').map_or((step, "0"), |(class, index)| (class, index.trim_end_matches(']')));
        let mut carry = false;
        let mut named = 0;
        let mut on_ancestor_path = true;
        for ((&previous, node), matched) in reachable.iter().zip(path).zip(next.iter_mut().skip(1)) {
            let available = previous || carry;
            let ancestor = ancestors.get(named).copied().filter(|_| on_ancestor_path);
            *matched = available
                && if class_step {
                    node.class == class_pattern.0 && (class_pattern.1 == "*" || class_pattern.1.parse::<usize>() == Ok(node.occurrence))
                } else {
                    node.named && step_matches(step, node.name_step(), ancestor)
                };
            carry = available && (descendant || (!class_step && !node.named));
            if node.named {
                on_ancestor_path = ancestor == Some(node.name_step());
                named += 1;
            }
        }
        std::mem::swap(&mut reachable, &mut next);
        next[0] = false;
    }
    Ok(reachable.last().copied().unwrap_or(false))
}

/// Expand the manifest's references to actual field SOM paths, retaining duplicate matches as
/// the XFA node collection does. For a PDF signature, skip resolved non-field nodes (XFA 3.3, p. 774).
pub fn referenced_field_soms(manifest: &SignatureManifest, candidates: &ManifestCandidates) -> Result<Vec<String>, XfaError> {
    if manifest.action == ManifestAction::All {
        return Ok(Vec::new());
    }
    let owner = canonical_som(&manifest.signature_field);
    let parent: Vec<&str> = owner.rsplit_once('.').map(|(path, _)| path.split('.').collect()).unwrap_or_default();
    let mut out = Vec::new();
    let mut work = 0usize;
    let mut matched_bytes = 0usize;
    let nodes = candidates
        .fields
        .iter()
        .filter(|som| !candidates.non_fields.contains(*som))
        .map(|som| (som, true))
        .chain(candidates.non_fields.iter().map(|som| (som, false)));
    for reference in &manifest.refs {
        let raw = reference.trim();
        let rooted = raw.strip_prefix("xfa[0].template[0].").or_else(|| raw.strip_prefix("$template.")).or_else(|| raw.strip_prefix("$form."));
        let absolute = rooted.is_some();
        let normalized = rooted.unwrap_or(raw);
        if normalized.len() > MAX_SOM_BYTES || !supported_pattern(&normalized) {
            return Err(XfaError::Malformed(format!("unsupported signature manifest reference {reference:?}")));
        }
        let mut steps = Vec::new();
        let mut descendant = false;
        for step in normalized.split('.') {
            if step.is_empty() {
                descendant = true;
            } else {
                steps.push((descendant, step));
                descendant = false;
            }
        }
        if steps.len() > MAX_DEPTH {
            return Err(XfaError::TooLarge("the signature manifest reference is too deeply nested".into()));
        }
        let depths: Vec<usize> = if absolute { vec![0] } else { (0..=parent.len()).rev().collect() };
        let has_class = steps.iter().any(|(_, step)| step.starts_with('#'));
        let mut resolved = false;
        let mut accept = |candidate: &str, is_field: bool| {
            resolved = true;
            if !is_field {
                return Ok(());
            }
            let field = if manifest.action == ManifestAction::Include {
                candidates.radio_groups.get(candidate).map_or(candidate, String::as_str)
            } else {
                candidate
            };
            matched_bytes = matched_bytes.saturating_add(field.len().saturating_add(std::mem::size_of::<String>()));
            if matched_bytes > MAX_MATCH_BYTES {
                return Err(XfaError::TooLarge("the signature manifest selects too many field names".into()));
            }
            out.push(field.to_string());
            Ok(())
        };
        for depth in depths {
            let ancestors = if absolute { &[][..] } else { &parent[depth..] };
            let mut found = false;
            if has_class {
                for (index, node) in candidates.class_nodes.iter().enumerate() {
                    if matches_class_steps(&steps, &candidates.class_nodes, index, &parent[..depth], ancestors, &mut work)? {
                        found = true;
                        accept(&node.som, node.field)?;
                    }
                }
            } else {
                for (candidate, is_field) in nodes.clone() {
                    work += 1;
                    if work > MAX_MATCH_WORK {
                        return Err(XfaError::TooLarge("the signature manifest needs too many node comparisons".into()));
                    }
                    if candidate.len() > MAX_SOM_BYTES {
                        return Err(XfaError::TooLarge("a node path is too long to resolve the signature manifest".into()));
                    }
                    let parts: Vec<&str> = candidate.split('.').collect();
                    if let Some(suffix) = parts.get(depth..)
                        && parts.iter().take(depth).copied().eq(parent[..depth].iter().copied())
                        && matches_steps(&steps, suffix, ancestors, &mut work)?
                    {
                        found = true;
                        accept(candidate, is_field)?;
                    }
                }
            }
            if found {
                break;
            }
        }
        if !resolved && (manifest.action == ManifestAction::Include || has_class) {
            return Err(XfaError::Malformed(format!("unresolved signature manifest reference {reference:?}")));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_inherits_refs_from_variables() {
        let xml = r##"<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/">
<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/">
 <subform name="form"><subform name="body">
  <field name="amount"><ui><numericEdit/></ui></field>
  <field name="sign"><ui><signature type="PDF1.6"><manifest action="include" use="#locked"/></signature></ui></field>
 </subform><variables><manifest id="locked"><ref>xfa[0].template[0].form[0].#subform[0].body[0].amount[0]</ref></manifest></variables></subform>
</template></xdp:xdp>"##;
        let manifests = signature_manifests(xml).unwrap();
        assert_eq!(manifests.len(), 1);
        assert_eq!(manifests[0].signature_field, "form[0].body[0].sign[0]");
        assert_eq!(manifests[0].action, ManifestAction::Include);
        assert_eq!(canonical_som(&manifests[0].refs[0]), "form[0].body[0].amount[0]");
    }

    #[test]
    fn a_manifest_requires_pdf16() {
        let xml = r#"<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/"><subform name="form">
            <field name="sign"><ui><signature><manifest action="all"/></signature></ui></field>
            </subform></template>"#;
        assert!(signature_manifests(xml).is_err());
    }

    #[test]
    fn relative_wildcards_and_descendants_keep_duplicate_references() {
        let manifest = SignatureManifest {
            signature_field: "form[0].body[0].sign[0]".into(),
            action: ManifestAction::Include,
            refs: vec!["rows[*]..amount[*]".into(), "rows[*]..amount[*]".into()],
            explicit: true,
            certify: None,
            lock_document: None,
        };
        let fields = vec![
            "form[0].body[0].rows[0].amount[0]".to_string(),
            "form[0].body[0].rows[1].nested[0].amount[0]".to_string(),
            "form[0].elsewhere[0].rows[0].amount[0]".to_string(),
        ];
        let candidates = ManifestCandidates { fields, ..Default::default() };
        let selected = referenced_field_soms(&manifest, &candidates).unwrap();
        let first = candidates.fields[0].as_str();
        let second = candidates.fields[1].as_str();
        assert_eq!(selected, [first, second, first, second]);
    }

    #[test]
    fn absolute_manifest_references_resolve_through_unnamed_subforms() {
        let field = "form[0].body[0].amount[0]";
        let xml = r#"<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/">
          <subform name="form">
            <subform><subform name="body"><field name="amount"/></subform></subform>
            <subform name="signer"><subform name="form"><subform name="body"><field name="amount"/></subform></subform></subform>
          </subform>
        </template>"#;
        let (template, _) = crate::parse(xml).unwrap();
        let candidates = manifest_candidates(&template, None, &HashMap::new()).unwrap();
        let mut manifest = SignatureManifest {
            signature_field: "form[0].signer[0].sign[0]".into(),
            action: ManifestAction::Include,
            refs: Vec::new(),
            explicit: true,
            certify: None,
            lock_document: None,
        };
        for root in ["$form", "$template", "xfa[0].template[0]"] {
            manifest.refs = vec![format!("{root}.form[0].#subform[0].body[0].amount[0]")];
            assert_eq!(referenced_field_soms(&manifest, &candidates).unwrap(), [field], "{root}");
        }
    }

    #[test]
    fn manifest_class_indexes_count_named_and_unnamed_subforms() {
        let xml = r#"<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/">
          <subform name="form">
            <field name="direct"/>
            <subform name="body"><field name="direct"/></subform>
            <subform><field name="other"/></subform>
            <field name="sign"><ui><signature type="PDF1.6"><manifest action="include"/></signature></ui></field>
          </subform>
        </template>"#;
        let (template, _) = crate::parse(xml).unwrap();
        let candidates = manifest_candidates(&template, None, &HashMap::new()).unwrap();
        let mut manifest = signature_manifests(xml).unwrap().remove(0);
        for root in ["$form", "$template", "xfa[0].template[0]"] {
            manifest.refs = vec![format!("{root}.form[0].#subform[0].direct[0]")];
            assert_eq!(referenced_field_soms(&manifest, &candidates).unwrap(), ["form[0].body[0].direct[0]"]);
            manifest.refs = vec![format!("{root}.form[0].#subform[1].other[0]")];
            assert_eq!(referenced_field_soms(&manifest, &candidates).unwrap(), ["form[0].other[0]"]);
            for action in [ManifestAction::Include, ManifestAction::Exclude] {
                manifest.action = action;
                manifest.refs = vec![format!("{root}.form[0].#subform[9].direct[0]")];
                assert!(referenced_field_soms(&manifest, &candidates).is_err());
            }
            manifest.action = ManifestAction::Include;
        }
    }

    #[test]
    fn manifest_omitted_ancestor_index_inherits_the_signers_row() {
        let mut manifest = SignatureManifest {
            signature_field: "form[0].row[1].sign[0]".into(),
            action: ManifestAction::Exclude,
            refs: vec!["row.amount".into()],
            explicit: true,
            certify: None,
            lock_document: None,
        };
        let first = "form[0].row[0].amount[0]";
        let second = "form[0].row[1].amount[0]";
        let candidates = ManifestCandidates { fields: vec![first.into(), second.into()], ..Default::default() };
        assert_eq!(referenced_field_soms(&manifest, &candidates).unwrap(), [second]);
        manifest.refs = vec!["row[0].amount".into()];
        assert_eq!(referenced_field_soms(&manifest, &candidates).unwrap(), [first]);
        manifest.refs = vec!["row[*].amount".into()];
        assert_eq!(referenced_field_soms(&manifest, &candidates).unwrap(), [first, second]);
    }

    #[test]
    fn signature_manifest_does_not_borrow_another_widgets_policy() {
        let xml = r#"<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/">
          <subform name="form"><subform name="row"><occur min="2" max="3" initial="2"/>
            <field name="sign"><ui><signature/></ui></field></subform></subform>
        </template>"#;
        let (template, _) = crate::parse(xml).unwrap();
        for row in [0, 1] {
            let som = format!("form[0].row[{row}].sign[0]");
            let names = HashMap::from([(som.clone(), "MappedApproval".into())]);
            assert!(signature_manifest_for_field(xml, &template, &names, &som).unwrap().is_none());
            assert_eq!(signature_manifest_for_field(xml, &template, &names, "MappedApproval").unwrap().unwrap().signature_field, som);
        }
    }

    #[test]
    fn manifest_page_area_classes_include_each_generated_master() {
        let xdp = crate::fixtures::repeated_print_button_template();
        let (template, _) = crate::parse(&xdp).unwrap();
        let mut pdf = pdfcraft_cos::Document::open(std::sync::Arc::new(crate::fixtures::shell(&xdp))).unwrap();
        crate::render_into(&mut pdf).unwrap();
        let names = crate::script::fields_by_som(&pdf);
        let candidates = manifest_candidates(&template, None, &names).unwrap();
        let mut manifest = SignatureManifest {
            signature_field: "form[0].sign[0]".into(),
            action: ManifestAction::Include,
            refs: vec!["$form.form[0].#pageSet[0].#pageArea[*].PrintButton1[0]".into()],
            explicit: true,
            certify: None,
            lock_document: None,
        };
        let all: Vec<_> = (0..3).map(|page| format!("master[{page}].PrintButton1[0]")).collect();
        assert!(all.iter().all(|som| names.contains_key(som)));
        assert_eq!(referenced_field_soms(&manifest, &candidates).unwrap(), all);
        manifest.refs[0] = "$form.form[0].#pageSet[0].#pageArea[0].PrintButton1[0]".into();
        assert_eq!(referenced_field_soms(&manifest, &candidates).unwrap(), &all[..1]);
        manifest.refs[0] = "$form.form[0].#pageSet[0].#pageArea[1].PrintButton1[0]".into();
        assert_eq!(referenced_field_soms(&manifest, &candidates).unwrap(), &all[1..2]);

        let first_only = HashMap::from([(all[0].clone(), names[&all[0]].clone())]);
        let candidates = manifest_candidates(&template, None, &first_only).unwrap();
        manifest.refs[0] = "$form.form[0].#pageSet[0].#pageArea[*].PrintButton1[0]".into();
        assert_eq!(referenced_field_soms(&manifest, &candidates).unwrap(), &all[..1]);
    }

    #[test]
    fn manifest_omitted_index_selects_only_the_first_detail_in_the_signers_row() {
        let mut manifest = SignatureManifest {
            signature_field: "form[0].row[1].sign[0]".into(),
            action: ManifestAction::Exclude,
            refs: vec!["detail.amount[0]".into()],
            explicit: true,
            certify: None,
            lock_document: None,
        };
        let other = "form[0].row[0].detail[0].amount[0]".to_string();
        let first = "form[0].row[1].detail[0].amount[0]".to_string();
        let second = "form[0].row[1].detail[1].amount[0]".to_string();
        let candidates = ManifestCandidates { fields: vec![other, first.clone(), second.clone()], ..Default::default() };
        assert_eq!(referenced_field_soms(&manifest, &candidates).unwrap(), [first.as_str()]);
        manifest.refs[0] = "detail[*].amount[0]".into();
        assert_eq!(referenced_field_soms(&manifest, &candidates).unwrap(), [first, second]);
    }

    #[test]
    fn malformed_som_index_is_not_silently_treated_as_a_wildcard() {
        let manifest = SignatureManifest {
            signature_field: "form[0].sign[0]".into(),
            action: ManifestAction::Include,
            refs: vec!["form[0].amount[broken".into()],
            explicit: true,
            certify: None,
            lock_document: None,
        };
        let candidates = ManifestCandidates { fields: vec!["form[0].amount[0]".into()], ..Default::default() };
        assert!(referenced_field_soms(&manifest, &candidates).is_err());
    }

    #[test]
    fn hidden_fields_are_manifest_candidates() {
        let xml = r#"<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/"><subform name="form">
            <field name="visible"><ui><textEdit/></ui></field>
            <field name="hidden" presence="hidden"><ui><textEdit/></ui></field>
            </subform></template>"#;
        let (template, _) = crate::parse(xml).unwrap();
        let candidates = manifest_candidates(&template, None, &HashMap::new()).unwrap();
        assert!(candidates.fields.contains(&"form[0].hidden[0]".to_string()));
    }

    #[test]
    fn author_mdp_and_required_document_lock_are_separate_from_manifest() {
        let xml = r#"<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/"><subform name="form">
            <field name="sign"><ui><signature type="PDF1.6"><filter><mdp signatureType="author" permissions="2"/>
            <lockDocument type="required">0</lockDocument></filter><manifest action="include"><ref>form[0].sign[0]</ref></manifest>
            </signature></ui></field></subform></template>"#;
        let manifest = signature_manifests(xml).unwrap().remove(0);
        assert_eq!(manifest.certify, Some(2));
        assert_eq!(manifest.lock_document, Some(true));
        assert_eq!(manifest.action, ManifestAction::Include);
    }

    #[test]
    fn repeated_signature_manifest_resolves_relative_refs_from_the_instance() {
        let xml = r#"<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/"><subform name="form">
            <subform name="row"><occur min="2" max="3" initial="2"/>
            <field name="amount"><ui><numericEdit/></ui></field>
            <field name="sign"><ui><signature type="PDF1.6"><filter><mdp signatureType="author" permissions="2"/>
            <lockDocument type="required">0</lockDocument></filter><manifest action="include"><ref>amount</ref></manifest>
            </signature></ui></field></subform></subform></template>"#;
        let (template, _) = crate::parse(xml).unwrap();
        let names = HashMap::from([("form[0].row[1].sign[0]".into(), "Second approval".into())]);
        let mut manifest = signature_manifest_for_field(xml, &template, &names, "Second approval").unwrap().unwrap();
        let candidates = manifest_candidates(&template, None, &names).unwrap();
        assert_eq!(manifest.signature_field, "form[0].row[1].sign[0]");
        assert_eq!(manifest.certify, Some(2));
        assert_eq!(manifest.lock_document, Some(true));
        assert_eq!(referenced_field_soms(&manifest, &candidates).unwrap(), ["form[0].row[1].amount[0]"]);

        manifest.refs.push("row[1]".into());
        assert_eq!(referenced_field_soms(&manifest, &candidates).unwrap(), ["form[0].row[1].amount[0]"]);

        manifest.refs.push("missing".into());
        assert!(referenced_field_soms(&manifest, &candidates).unwrap_err().to_string().contains("missing"));
        manifest.action = ManifestAction::Exclude;
        assert_eq!(referenced_field_soms(&manifest, &candidates).unwrap(), ["form[0].row[1].amount[0]"]);
    }
}
