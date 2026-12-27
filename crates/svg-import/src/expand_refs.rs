// Written for pdfcraft; no pdfcer counterpart.
//! What each SVG element costs and refers to, for the bound in `expand`.
//!
//! Values are read with the parsers usvg reads them with (`simplecss` for CSS, `svgtypes` for the
//! rest), and wherever usvg picks one of several values all of them are kept: every matching rule
//! counts, whatever the cascade says, and a prefixed attribute counts like a bare one.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::str::FromStr;

use craft_svg::tree::usvg::roxmltree::{Document, Node, NodeId};
use simplecss::{AttributeOperator, DeclarationTokenizer, Element, PseudoClass, StyleSheet};
use svgtypes::{FilterValue, FilterValueListParser, FuncIRI, IRI, Length, LengthUnit, Paint, PathParser, PathSegment, PointsParser};

const XLINK: &str = "http://www.w3.org/1999/xlink";
const SVG_NS: &str = "http://www.w3.org/2000/svg";
const SHAPES: [&str; 12] = ["path", "rect", "circle", "ellipse", "line", "polyline", "polygon", "image", "text", "tspan", "textPath", "tref"];
/// First words of the properties shapes inherit, which usvg reads again for every shape below.
const INHERITED: [&str; 16] = [
    "fill",
    "stroke",
    "font",
    "text",
    "marker",
    "color",
    "clip",
    "letter",
    "word",
    "shape",
    "image",
    "paint",
    "visibility",
    "writing",
    "direction",
    "space",
];
/// Steps of selector matching and declaration reading a file may take; the preflight lets a sheet
/// that parses try five million selectors.
const MAX_CSS_STEPS: u64 = 1 << 26;
/// Most compound selectors joined by combinators in one selector. `simplecss` matches them by
/// recursion, one call for each, on whatever stack the caller has; real sheets stay under ten.
const MAX_SELECTOR_PARTS: usize = 64;

/// How often usvg builds what a property refers to.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Times {
    /// Once for the element that carries it.
    Once,
    /// For each shape below, as a paint.
    Paint,
    /// At one end of each shape below, as a marker.
    End,
    /// At each vertex below, as a marker.
    Vertex,
}

/// What one element adds by itself.
#[derive(Default)]
pub(super) struct Own<'a> {
    pub(super) refs: Vec<(Times, &'a str)>,
    /// Targets of every `href`; for a `<use>`, of the one usvg follows.
    pub(super) hrefs: Vec<&'a str>,
    /// Extra cost for each shape below: long inherited lists are read again for every shape.
    pub(super) long: u64,
    pub(super) cost: u64,
    pub(super) shapes: u64,
    pub(super) verts: u64,
    /// The largest radius in absolute units, as a share of the box and of the font size.
    radius: f64,
    box_radius: f64,
    text_radius: f64,
    /// The element's own box sizes or font size are more than 100% of what they are relative to.
    box_grows: bool,
    text_grows: bool,
    /// The box is written in `em` or `ex`, so it grows with the font size.
    box_em: bool,
}

#[derive(Default)]
pub(super) struct Facts<'a> {
    pub(super) own: HashMap<NodeId, Own<'a>>,
    pub(super) by_id: HashMap<&'a str, Vec<NodeId>>,
    /// `context-fill` or `context-stroke` is used: a marker's shapes take the paint of its host.
    pub(super) context: bool,
    /// A clip path, mask or filter is `inherit`, which hides a reference.
    inherit: bool,
    /// The largest box side or font size written in absolute units.
    base: f64,
}

/// usvg reads elements with no namespace or in the SVG namespace.
pub(super) fn in_svg(node: Node) -> bool {
    matches!(node.tag_name().namespace(), None | Some(SVG_NS))
}

/// Read every element of `xml`, or say why the drawing has to be refused.
pub(super) fn read<'a>(xml: &'a Document<'_>) -> Result<Facts<'a>, &'static str> {
    let left = Cell::new(MAX_CSS_STEPS);
    let mut sheet = StyleSheet::new();
    for style in xml.descendants().filter(|n| n.is_element() && n.tag_name().name() == "style") {
        let text = style.text().unwrap_or("");
        // Each sheet sorts all the rules again, and every selector of a comma list gets a copy of
        // the declarations. The parser cannot be stopped, so the steps are taken before it runs.
        let copies = count(text, ',').saturating_mul(count(text, ':')).saturating_mul(4);
        if !spend(&left, copies.saturating_add(len(sheet.rules.len()))) {
            return Err("its stylesheets take too much work to read: a sheet expands to too many copies of its rules");
        }
        sheet.parse_more(text);
    }
    // Measured on what `simplecss` kept, so what it skipped over cannot be miscounted.
    if sheet.rules.iter().any(|rule| selector_parts(&rule.selector) > MAX_SELECTOR_PARTS) {
        return Err("its stylesheets take too much work to read: a selector joins too many parts");
    }
    // A `tref` looks through the whole file for its target and copies the text in that.
    let text = xml.descendants().filter(Node::is_text).fold(0u64, |n, t| n.saturating_add(len(t.text().unwrap_or("").len())));
    let tref = len(xml.descendants().count()) / 64 + text / 256;
    let mut facts = Facts { base: 100.0 * 96.0, ..Facts::default() };
    for node in xml.descendants().filter(Node::is_element) {
        let mut own = facts.element(node, &sheet, &left);
        if node.tag_name().name() == "tref" {
            own.cost = own.cost.saturating_add(tref);
        }
        facts.own.insert(node.id(), own);
        if left.get() == 0 {
            return Err("its stylesheet expands to too many rule matches");
        }
    }
    if facts.inherit && facts.own.values().any(|own| own.refs.iter().any(|r| r.0 == Times::Once)) {
        return Err("it cannot be told what it expands to: a clip path, mask or filter is `inherit`");
    }
    let (base, growth) = (facts.base, facts.growth(xml));
    let share = |radius: f64, grows: bool| if grows && radius > 0.0 { f64::INFINITY } else { radius * base };
    for (id, own) in &mut facts.own {
        let (text_grows, box_grows) = growth.get(id).copied().unwrap_or((true, true));
        let radius = own.radius.max(share(own.box_radius, box_grows)).max(share(own.text_radius, text_grows));
        let verts = own.verts.saturating_add(arc_vertices(radius)).saturating_add(16);
        own.verts = own.shapes.saturating_mul(verts);
    }
    Ok(facts)
}

impl<'a> Facts<'a> {
    fn element(&mut self, node: Node<'a, '_>, sheet: &StyleSheet<'a>, left: &Cell<u64>) -> Own<'a> {
        let tag = node.tag_name().name();
        let mut own = Own::default();
        let mut bytes = 0;
        for attribute in node.attributes() {
            let value = attribute.value();
            bytes += value.len();
            match attribute.name() {
                "id" => self.by_id.entry(value).or_default().push(node.id()),
                "style" => DeclarationTokenizer::from(value).for_each(|d| self.property(&mut own, tag, d.name, d.value)),
                name => self.property(&mut own, tag, name, value),
            }
        }
        own.hrefs = hrefs(node, tag);
        let before = left.get();
        let element = Counted { node, left };
        for rule in &sheet.rules {
            if spend(left, 1) && rule.selector.matches(&element) {
                for d in &rule.declarations {
                    if spend(left, 4 + len(d.value.len()) / 4) {
                        self.property(&mut own, tag, d.name, d.value);
                    }
                }
            }
        }
        let others = node.children().filter(|n| !n.is_element());
        let (count, text) = others.fold((0, 0), |(n, t), c| (n + 1, t + c.text().map_or(0, str::len)));
        // usvg copies the element, reads its attributes and matches the rules again for each use.
        own.cost = 1 + count / 2 + len(bytes + text) / 256 + (before - left.get()) / 128;
        own.shapes = own.shapes.max(u64::from(SHAPES.contains(&tag)));
        own
    }

    fn property(&mut self, own: &mut Own<'a>, tag: &str, name: &str, value: &'a str) {
        if value.len() >= 256 && INHERITED.contains(&name.split('-').next().unwrap_or(name)) {
            own.long = own.long.saturating_add(len(value.len()) / 256);
        }
        let link = || FuncIRI::from_str(value).ok().map(|l| l.0);
        match name {
            "marker-start" | "marker-end" => own.refs.extend(link().map(|id| (Times::End, id))),
            "marker-mid" | "marker" => own.refs.extend(link().map(|id| (Times::Vertex, id))),
            "clip-path" | "mask" | "filter" if value.trim() == "inherit" => self.inherit = true,
            "clip-path" | "mask" => own.refs.extend(link().map(|id| (Times::Once, id))),
            "filter" => {
                let list = FilterValueListParser::from(value).map_while(Result::ok);
                own.refs.extend(list.filter_map(|f| if let FilterValue::Url(id) = f { Some((Times::Once, id)) } else { None }));
            }
            // usvg looks for pattern loops through the paint of every element, drawn or not, so
            // one that has a paint of another element counts as a shape.
            "fill" | "stroke" if value.trim() == "inherit" => own.shapes = 1,
            "fill" | "stroke" => match Paint::from_str(value) {
                Ok(Paint::FuncIRI(id, _)) => {
                    own.refs.push((Times::Paint, id));
                    own.shapes = 1;
                }
                Ok(Paint::ContextFill | Paint::ContextStroke) => self.context = true,
                _ => {}
            },
            "d" => own.verts = own.verts.saturating_add(path_vertices(value)),
            "points" => own.verts = own.verts.saturating_add(len(PointsParser::from(value).count())),
            "r" | "rx" | "ry" => own.radius(value),
            "font-size" | "font" => own.text_grows |= self.lengths(value),
            "viewBox" => {
                own.box_em |= in_font_units(value);
                own.box_grows |= self.lengths(value);
            }
            "width" | "height" if matches!(tag, "svg" | "use" | "symbol") => {
                own.box_em |= in_font_units(value);
                own.box_grows |= self.lengths(value);
            }
            _ => {}
        }
    }

    /// For each element, whether the font size and the box a relative radius is a share of can
    /// be more than `base`: when its own or an ancestor's is. What a `use` expands to takes the
    /// font size from the `use`, and what a marker, pattern, clip path, mask or filter holds takes
    /// the box from what refers to it, so inside a target any referrer that grows counts.
    fn growth(&self, xml: &Document<'a>) -> HashMap<NodeId, (bool, bool)> {
        let targets = |only_uses: bool| -> HashSet<NodeId> {
            let from = xml.descendants().filter(|n| n.is_element() && (!only_uses || n.tag_name().name() == "use"));
            let ids = from.filter_map(|n| self.own.get(&n.id())).flat_map(|o| o.hrefs.iter().copied().chain(o.refs.iter().map(|r| r.1)));
            // Each id is looked up once however many elements share it or refer to it.
            let ids: HashSet<&str> = ids.collect();
            ids.into_iter().filter_map(|id| self.by_id.get(id)).flatten().copied().collect()
        };
        let (of_uses, of_all) = (targets(true), targets(false));
        // Per element: text grows, box grows, inside what a `use` copies, inside any target, a box
        // in font units at or above.
        let mut state: HashMap<NodeId, [bool; 5]> = HashMap::new();
        let (mut use_text, mut referrers) = (false, Vec::new());
        for node in xml.descendants().filter(Node::is_element) {
            let above = node.parent().and_then(|p| state.get(&p.id())).copied().unwrap_or_default();
            let own = self.own.get(&node.id());
            let text = above[0] || own.is_some_and(|o| o.text_grows);
            let em_box = above[4] || own.is_some_and(|o| o.box_em);
            let boxed = above[1] || own.is_some_and(|o| o.box_grows || (o.box_em && text));
            if node.tag_name().name() == "use" {
                use_text |= text;
            }
            let in_use = above[2] || of_uses.contains(&node.id());
            if own.is_some_and(|o| !o.hrefs.is_empty() || !o.refs.is_empty()) {
                referrers.push((boxed, in_use, em_box));
            }
            state.insert(node.id(), [text, boxed, in_use, above[3] || of_all.contains(&node.id()), em_box]);
        }
        // A referrer also grows when it stands in what a growing `use` copies and its box is in
        // font units. What that adds to `refer_box` comes from no other flag, so once is enough.
        let refer_box = referrers.iter().any(|&(boxed, in_use, em_box)| boxed || (in_use && use_text && em_box));
        let seen = |[text, boxed, in_use, in_any, em_box]: [bool; 5]| {
            (text || (in_use && use_text), boxed || (in_any && refer_box) || (in_use && use_text && em_box))
        };
        state.into_iter().map(|(id, flags)| (id, seen(flags))).collect()
    }

    /// Take in the lengths of `value`, which a radius may be a share of. True if one is more than
    /// the length it is itself relative to.
    fn lengths(&mut self, value: &str) -> bool {
        let mut grows = false;
        for part in value.split(|c: char| c.is_whitespace() || c == ',' || c == '/') {
            grows |= part == "larger";
            let Ok(length) = Length::from_str(part) else { continue };
            match length.unit {
                LengthUnit::Percent => grows |= length.number > 100.0,
                LengthUnit::Em | LengthUnit::Ex => grows |= length.number > 1.0,
                _ => self.base = self.base.max(length.number.abs() * 96.0),
            }
        }
        grows
    }
}

impl Own<'_> {
    /// An absolute unit is at most the 96 px of an inch.
    fn radius(&mut self, value: &str) {
        let Ok(length) = Length::from_str(value) else { return };
        let number = length.number.abs();
        match length.unit {
            LengthUnit::Percent => self.box_radius = self.box_radius.max(number),
            LengthUnit::Em | LengthUnit::Ex => self.text_radius = self.text_radius.max(number),
            _ => self.radius = self.radius.max(number * 96.0),
        }
    }
}

/// The targets of the element's `href`s. A `<use>` follows the bare one if there is one, else the
/// XLink one; for the rest all are kept.
fn hrefs<'a>(node: Node<'a, '_>, tag: &str) -> Vec<&'a str> {
    if !matches!(tag, "use" | "pattern" | "linearGradient" | "radialGradient" | "filter" | "feImage") {
        return Vec::new();
    }
    let all = || node.attributes().filter(|a| a.name() == "href");
    let bare = tag == "use" && all().any(|a| a.namespace().is_none());
    let read = all().filter(|a| if bare { a.namespace().is_none() } else { tag != "use" || a.namespace() == Some(XLINK) });
    read.filter_map(|a| IRI::from_str(a.value()).ok()).map(|l| l.0).collect()
}

/// At least the vertices usvg's path for `d` has. The segments are read one by one, never through
/// usvg's own simplifying parser, which is what turns one arc into thousands of curves.
fn path_vertices(d: &str) -> u64 {
    let (mut verts, mut reach) = (0u64, 0.0f64);
    for segment in PathParser::from(d).map_while(Result::ok) {
        let (x, y) = match segment {
            PathSegment::MoveTo { x, y, .. } | PathSegment::LineTo { x, y, .. } | PathSegment::CurveTo { x, y, .. } => (x, y),
            PathSegment::SmoothCurveTo { x, y, .. } | PathSegment::Quadratic { x, y, .. } => (x, y),
            PathSegment::SmoothQuadratic { x, y, .. } | PathSegment::EllipticalArc { x, y, .. } => (x, y),
            PathSegment::HorizontalLineTo { x, .. } => (x, 0.0),
            PathSegment::VerticalLineTo { y, .. } => (0.0, y),
            PathSegment::ClosePath { .. } => (0.0, 0.0),
        };
        reach += x.abs() + y.abs();
        // A segment after a close starts with a move of its own.
        verts = verts.saturating_add(2);
        if let PathSegment::EllipticalArc { rx, ry, .. } = segment {
            let (least, most) = (rx.abs().min(ry.abs()), rx.abs().max(ry.abs()));
            // Radii too short to reach are scaled up until they do; next to none is a line.
            if least > 1e-5 {
                verts = verts.saturating_add(arc_vertices(most * (2.0 * reach / least).max(1.0)));
            }
        }
    }
    verts
}

/// At least the curves a full turn of radius `r` is flattened to: kurbo keeps them within 0.1 of
/// the arc, which takes the sixth root of 11.2 r.
fn arc_vertices(r: f64) -> u64 {
    // A float cast saturates, and an endless radius is meant to.
    if r.is_finite() { ((12.0 * r).powf(1.0 / 6.0) as u64).saturating_add(4) } else { u64::MAX }
}

/// Whether any length in `value` is in `em` or `ex`.
fn in_font_units(value: &str) -> bool {
    let parts = value.split(|c: char| c.is_whitespace() || c == ',');
    parts.filter_map(|p| Length::from_str(p).ok()).any(|l| matches!(l.unit, LengthUnit::Em | LengthUnit::Ex))
}

/// How many compound selectors `selector` joins, or more than that if it is longer than the
/// first `MAX_SELECTOR_PARTS + 1`. Its text has one space for each join, and more for the spaces
/// of attribute values.
fn selector_parts(selector: &simplecss::Selector<'_>) -> usize {
    struct Spaces(usize);
    impl std::fmt::Write for Spaces {
        fn write_str(&mut self, text: &str) -> std::fmt::Result {
            self.0 = self.0.saturating_add(text.matches(' ').count());
            if self.0 > MAX_SELECTOR_PARTS { Err(std::fmt::Error) } else { Ok(()) }
        }
    }
    let mut spaces = Spaces(0);
    // An error is only the count passing the limit.
    let _ = std::fmt::write(&mut spaces, format_args!("{selector}"));
    spaces.0 + 1
}

fn len(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

fn count(text: &str, c: char) -> u64 {
    len(text.matches(c).count())
}

/// Take `steps` from `left`; false once it is spent.
fn spend(left: &Cell<u64>, steps: u64) -> bool {
    left.set(left.get().saturating_sub(steps));
    left.get() > 0
}

/// An element as usvg shows it to `simplecss`, with every step of a selector match counted: a few
/// descendant combinators over deep nesting try exponentially many ancestors.
struct Counted<'c, 'a, 'i> {
    node: Node<'a, 'i>,
    left: &'c Cell<u64>,
}

impl Counted<'_, '_, '_> {
    fn first(&self, nodes: impl Iterator<Item = Self>) -> Option<Self> {
        nodes.take_while(|_| spend(self.left, 1)).find(|n| n.node.is_element())
    }
}

impl<'a, 'i> Element for Counted<'_, 'a, 'i> {
    fn parent_element(&self) -> Option<Self> {
        self.first(self.node.ancestors().skip(1).map(|node| Self { node, left: self.left }))
    }

    fn prev_sibling_element(&self) -> Option<Self> {
        self.first(self.node.prev_siblings().skip(1).map(|node| Self { node, left: self.left }))
    }

    fn has_local_name(&self, name: &str) -> bool {
        self.node.tag_name().name() == name
    }

    fn attribute_matches(&self, local_name: &str, operator: AttributeOperator<'_>) -> bool {
        self.node.attribute(local_name).is_some_and(|value| spend(self.left, 1 + len(value.len()) / 8) && operator.matches(value))
    }

    fn pseudo_class_matches(&self, class: PseudoClass<'_>) -> bool {
        matches!(class, PseudoClass::FirstChild) && self.prev_sibling_element().is_none()
    }
}
