//! Numeric date pictures supplied by the form (XFA 3.3 pp. 943–968, 1153–1156).
use super::{Common, Field, Node, Subform, XmlNode, child, children};
use std::collections::BTreeMap;

type Patterns<'a> = BTreeMap<&'a str, BTreeMap<&'a str, &'a str>>;

pub(super) fn expand_dates(root: XmlNode, form: &mut Subform) {
    if root.tag_name().name() != "xdp" {
        return;
    }
    let Some(set) = child(root, "localeSet") else { return };
    let mut dates = Patterns::new();
    for locale in children(set, "locale") {
        let (Some(name), Some(patterns)) = (locale.attribute("name"), child(locale, "datePatterns")) else { continue };
        // The same name can be looked up for every pattern in the packet.
        if name.is_empty() || name.len() > 128 {
            continue;
        }
        for date in children(patterns, "datePattern") {
            if let (Some(style @ ("short" | "med" | "long" | "full")), Some(pattern)) = (date.attribute("name"), date.text()) {
                let pattern = pattern.trim();
                if !pattern.is_empty() {
                    dates.entry(name).or_default().entry(style).or_insert(pattern);
                }
            }
        }
    }
    if dates.is_empty() {
        return;
    }
    let ambient = child(root, "config")
        .and_then(|config| {
            let setting = |node| {
                child(node, "common")
                    .and_then(|common| child(common, "locale"))
                    .and_then(|locale| locale.text())
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && s.len() <= 128)
            };
            ["present", "acrobat", "agent"].iter().filter_map(|name| child(config, name)).find_map(setting).or_else(|| setting(config))
        })
        .unwrap_or("en_US");
    subform(form, ambient, ambient, &dates);
}

fn locale<'a>(common: &'a Common, inherited: &'a str, ambient: &'a str) -> &'a str {
    match common.props.attrs.iter().find(|(k, _)| k == "locale").map(|(_, v)| v.trim()) {
        Some("ambient") => ambient,
        None | Some("") => inherited,
        Some(name) => name,
    }
}

fn subform(form: &mut Subform, inherited: &str, ambient: &str, dates: &Patterns) {
    let here = locale(&form.common, inherited, ambient);
    nodes(&mut form.children, here, ambient, dates);
    if let Some(set) = &mut form.page_set {
        for page in &mut set.areas {
            nodes(&mut page.items, here, ambient, dates);
        }
    }
}

fn nodes(items: &mut [Node], inherited: &str, ambient: &str, dates: &Patterns) {
    for node in items {
        match node {
            Node::Subform(s) => subform(s, inherited, ambient, dates),
            Node::Area(a) => nodes(&mut a.children, inherited, ambient, dates),
            Node::Field(f) => field(f, inherited, ambient, dates),
            Node::ExclGroup(g) => {
                let here = locale(&g.common, inherited, ambient);
                for f in &mut g.fields {
                    field(f, here, ambient, dates);
                }
            }
            Node::Draw(_) => {}
        }
    }
}

fn field(f: &mut Field, inherited: &str, ambient: &str, dates: &Patterns) {
    let here = locale(&f.common, inherited, ambient);
    if here.len() > 128 {
        return;
    }
    let language = here.split_once('_').map(|(lang, _)| lang);
    for (picture, editing) in [(&mut f.picture, true), (&mut f.display_picture, false), (&mut f.data_picture, false)] {
        let Some(picture) = picture else { continue };
        let style = match picture.trim() {
            "date.short{}" => "short",
            "date.medium{}" | "date.default{}" => "med",
            "date.long{}" => "long",
            "date.full{}" => "full",
            _ => continue,
        };
        let lookup = |name: &str| dates.get(name)?.get(style).copied();
        let Some(pattern) = lookup(here).or_else(|| language.and_then(lookup)).or_else(|| lookup("en_US")) else { continue };
        // A numeric pattern can use the existing date machinery. Do not silently
        // substitute English month or weekday names for a packet's local symbols.
        if pattern.len() > 64 || !pattern.chars().all(|c| "YMD-/., ".contains(c)) {
            continue;
        }
        let mut parts = crate::data::date_tokens(pattern);
        // A variable-width day or month consumes the first digit of a following
        // numeric token. A two-digit edit year can change century on the next save.
        if parts.windows(2).any(|p| matches!(p[0].as_str(), "m" | "d") && p[1].starts_with(['d', 'm', 'y']))
            || (editing && parts.iter().any(|p| p == "yy"))
        {
            continue;
        }
        parts.retain(|p| p.starts_with(['d', 'm', 'y']));
        parts.sort();
        if let [day, month, year] = parts.as_slice()
            && matches!(day.as_str(), "d" | "dd")
            && matches!(month.as_str(), "m" | "mm")
            && matches!(year.as_str(), "yy" | "yyyy")
        {
            *picture = format!("date{{{pattern}}}");
        }
    }
}
