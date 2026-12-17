//! XHTML list counters in an XFA 3.3 rich value (XFA 3.3, List Support).

use super::XmlNode;

pub(super) fn supported(value: XmlNode<'_>) -> bool {
    let Some((major, minor)) = value
        .tag_name()
        .namespace()
        .and_then(|ns| ns.strip_prefix("http://www.xfa.org/schema/xfa-template/"))
        .and_then(|version| version.trim_end_matches('/').split_once('.'))
    else {
        return false;
    };
    major.parse::<u32>().ok().zip(minor.parse::<u32>().ok()).is_some_and(|version| version > (3, 2))
}

fn css<'a>(node: XmlNode<'a>, name: &str) -> Option<&'a str> {
    node.attribute("style")?.split(';').rev().filter_map(|s| s.split_once(':')).find(|(k, _)| k.trim() == name).map(|(_, v)| v.trim())
}

#[derive(Clone, Copy)]
enum Kind {
    Disc,
    Circle,
    Square,
    Decimal,
    Alpha(bool),
    Roman(bool),
    None,
}

impl Kind {
    fn of(node: XmlNode<'_>, default: Self) -> Self {
        match css(node, "list-style-type").or_else(|| node.attribute("type")) {
            Some("disc") => Self::Disc,
            Some("circle") => Self::Circle,
            Some("square") => Self::Square,
            Some("decimal" | "1") => Self::Decimal,
            Some("lower-alpha" | "lower-latin" | "a") => Self::Alpha(false),
            Some("upper-alpha" | "upper-latin" | "A") => Self::Alpha(true),
            Some("lower-roman" | "i") => Self::Roman(false),
            Some("upper-roman" | "I") => Self::Roman(true),
            Some("none") => Self::None,
            _ => default,
        }
    }

    fn component(self, value: i32) -> String {
        match self {
            Self::Disc => "•".into(),
            Self::Circle => "○".into(),
            Self::Square => "▪".into(),
            Self::None => String::new(),
            Self::Alpha(upper) if value > 0 => {
                let mut n = value;
                let mut chars = Vec::new();
                while n > 0 {
                    n -= 1;
                    chars.push(char::from(if upper { b'A' } else { b'a' } + (n % 26) as u8));
                    n /= 26;
                }
                chars.into_iter().rev().collect()
            }
            Self::Roman(upper) if (1..=3999).contains(&value) => {
                let numeral = pdfcraft_cos::page_labels::roman(value as u64, 16).unwrap_or_else(|| value.to_string());
                if upper { numeral.to_ascii_uppercase() } else { numeral }
            }
            _ => value.to_string(),
        }
    }
}

pub(super) struct Counter {
    kind: Kind,
    next: i32,
    component: String,
    compound: bool,
}

impl Counter {
    pub(super) fn new(node: XmlNode<'_>, parents: &[Self]) -> Self {
        let default = if node.tag_name().name() == "ol" {
            Kind::Decimal
        } else {
            match parents.len() {
                0 => Kind::Disc,
                1 => Kind::Circle,
                _ => Kind::Square,
            }
        };
        Self {
            kind: Kind::of(node, default),
            next: node.attribute("start").and_then(|s| s.trim().parse().ok()).unwrap_or(1),
            component: String::new(),
            compound: match css(node, "xfa-list-item-tags") {
                Some("compound") => true,
                Some("simple") => false,
                _ => parents.last().is_some_and(|p| p.compound),
            },
        }
    }

    pub(super) fn next_marker(stack: &mut [Self], item: XmlNode<'_>) -> String {
        let Some((counter, parents)) = stack.split_last_mut() else { return String::new() };
        let value = item.attribute("value").and_then(|s| s.trim().parse().ok()).unwrap_or(counter.next);
        counter.next = value.saturating_add(1);
        let kind = Kind::of(item, counter.kind);
        counter.component = kind.component(value);
        let mut marker = String::new();
        if counter.component.is_empty() {
            return marker;
        }
        if counter.compound {
            for p in parents.iter().filter(|p| !p.component.is_empty()) {
                marker.push_str(&p.component);
                marker.push('.');
            }
        }
        marker.push_str(&counter.component);
        if matches!(kind, Kind::Decimal | Kind::Alpha(_) | Kind::Roman(_)) {
            marker.push('.');
        }
        marker
    }
}
