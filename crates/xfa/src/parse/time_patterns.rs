//! Numeric time patterns supplied by the form (XFA 3.3 pp. 943–968, 1153–1156).
//! Expand named pictures before layout so the same pattern reaches widget creation and reset.

use super::{Common, Node, Subform, Ui, XmlNode, child, children, text_of};
use std::collections::HashMap;

type Patterns<'a> = HashMap<(&'a str, &'a str), String>;

pub(super) fn apply(root: XmlNode, form: &mut Subform) {
    if root.tag_name().name() != "xdp" {
        return;
    }
    let Some(set) = child(root, "localeSet") else { return };
    let mut patterns = Patterns::new();
    for locale in children(set, "locale") {
        let Some(name) = locale.attribute("name").map(str::trim).filter(|s| !s.is_empty() && s.len() <= 64) else { continue };
        let Some(times) = child(locale, "timePatterns") else { continue };
        for time in children(times, "timePattern") {
            let Some(style @ ("short" | "medium" | "long" | "full")) = time.attribute("name") else { continue };
            let text = text_of(time);
            let pattern = text.trim();
            // A named pattern can be used by every field. Bound the expansion and leave
            // localized meridiems and zones alone until the widget can represent them.
            if pattern.len() <= 64 && pattern.contains('H') && pattern.chars().all(|c| "HMS:., -".contains(c)) {
                let clause = format!("time{{{pattern}}}");
                if crate::data::time_letters(&clause).is_some() {
                    patterns.entry((name, style)).or_insert(clause);
                }
            }
        }
    }
    if patterns.is_empty() {
        return;
    }
    let ambient = child(root, "config").and_then(|c| child(c, "common")).and_then(|c| child(c, "locale")).map(text_of);
    let ambient = ambient.as_deref().map(str::trim).filter(|s| !s.is_empty() && s.len() <= 64).unwrap_or("en_US");
    apply_subform(form, ambient, ambient, &patterns);
}

fn locale<'a>(common: &'a Common, inherited: &'a str, ambient: &'a str) -> &'a str {
    common
        .props
        .attrs
        .iter()
        .find(|(k, _)| k == "locale")
        .map(|(_, v)| v.trim())
        .filter(|s| !s.is_empty() && s.len() <= 64)
        .map(|s| if s == "ambient" { ambient } else { s })
        .unwrap_or(inherited)
}

fn apply_subform(form: &mut Subform, inherited: &str, ambient: &str, patterns: &Patterns<'_>) {
    let name = locale(&form.common, inherited, ambient);
    apply_nodes(&mut form.children, name, ambient, patterns);
    if let Some(set) = &mut form.page_set {
        for area in &mut set.areas {
            apply_nodes(&mut area.items, name, ambient, patterns);
        }
    }
}

fn apply_nodes(nodes: &mut [Node], inherited: &str, ambient: &str, patterns: &Patterns<'_>) {
    for node in nodes {
        match node {
            Node::Subform(s) => apply_subform(s, inherited, ambient, patterns),
            Node::Area(a) => apply_nodes(&mut a.children, inherited, ambient, patterns),
            Node::Field(f) if f.ui == Ui::DateTimeEdit => {
                let name = locale(&f.common, inherited, ambient);
                let language = name.split_once(['_', '-']).map_or(name, |(lang, _)| lang);
                for picture in [&mut f.picture, &mut f.display_picture].into_iter().flatten() {
                    let Some(style) = picture.strip_prefix("time.").and_then(|p| p.strip_suffix("{}")) else { continue };
                    let style = if style == "default" { "medium" } else { style };
                    if let Some(pattern) = [name, language, "en_US"].into_iter().find_map(|key| patterns.get(&(key, style))).cloned() {
                        *picture = pattern;
                    }
                }
            }
            _ => {}
        }
    }
}
