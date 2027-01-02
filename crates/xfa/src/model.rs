//! The template model: what the layout engine needs from an XFA template (XFA 3.3 part 2,
//! "Template Specification"). Every measurement is in points, every position is top-left
//! based, as in XFA itself.

/// Whether an object is shown and whether it takes space.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Presence {
    #[default]
    Visible,
    /// Takes space, draws nothing.
    Invisible,
    /// Takes no space.
    Hidden,
    /// Hidden, and its scripts don't run.
    Inactive,
}

impl Presence {
    pub fn parse(s: Option<&str>) -> Presence {
        match s.map(str::trim) {
            Some("invisible") => Presence::Invisible,
            Some("hidden") => Presence::Hidden,
            Some("inactive") => Presence::Inactive,
            _ => Presence::Visible,
        }
    }

    /// Takes space in the layout.
    pub fn occupies(self) -> bool {
        matches!(self, Presence::Visible | Presence::Invisible)
    }
}

/// How a subform places its children.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Layout {
    #[default]
    Positioned,
    /// Top to bottom.
    Tb,
    /// Left to right, then top to bottom.
    LrTb,
    /// Right to left, then top to bottom (laid out like `LrTb`, mirrored).
    RlTb,
    Table,
    Row,
}

impl Layout {
    pub fn parse(s: Option<&str>) -> Layout {
        match s.map(str::trim) {
            Some("tb") => Layout::Tb,
            Some("lr-tb") => Layout::LrTb,
            Some("rl-tb") => Layout::RlTb,
            Some("table") => Layout::Table,
            Some("row") => Layout::Row,
            _ => Layout::Positioned,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Margin {
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
    pub left: f64,
}

impl Margin {
    pub fn horizontal(&self) -> f64 {
        self.left + self.right
    }

    pub fn vertical(&self) -> f64 {
        self.top + self.bottom
    }
}

/// An RGB colour, components 0–1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Color(pub [f64; 3]);

impl Color {
    pub const BLACK: Color = Color([0.0, 0.0, 0.0]);
    pub const WHITE: Color = Color([1.0, 1.0, 1.0]);

    /// `value="r,g,b"` with components 0–255.
    pub fn parse(s: &str) -> Option<Color> {
        let mut parts = s.split(',').map(|p| p.trim().parse::<f64>().ok());
        let (r, g, b) = (parts.next()??, parts.next()??, parts.next()??);
        let c = |v: f64| if v.is_finite() { (v / 255.0).clamp(0.0, 1.0) } else { 0.0 };
        Some(Color([c(r), c(g), c(b)]))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Stroke {
    #[default]
    Solid,
    Dashed,
    Dotted,
    /// Raised, lowered, etched and embossed: drawn as a solid grey line.
    Relief,
}

/// One side of a border.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Edge {
    pub presence: Presence,
    pub thickness: f64,
    pub color: Color,
    pub stroke: Stroke,
}

impl Default for Edge {
    fn default() -> Self {
        Edge { presence: Presence::Visible, thickness: 0.5, color: Color::BLACK, stroke: Stroke::Solid }
    }
}

impl Edge {
    pub fn visible(&self) -> bool {
        self.presence == Presence::Visible && self.thickness > 0.0
    }
}

/// One corner of a border: how far it rounds the box (`radius`), and whether the curve goes
/// into the box (`inverted`) rather than around it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Corner {
    pub presence: Presence,
    pub radius: f64,
    pub inverted: bool,
}

/// A box border: four edges (top, right, bottom, left), four corners (top-left, top-right,
/// bottom-right, bottom-left) and a fill.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Border {
    pub presence: Presence,
    pub edges: [Edge; 4],
    pub corners: [Corner; 4],
    pub fill: Option<Color>,
}

impl Border {
    pub fn visible_edges(&self) -> [bool; 4] {
        if self.presence != Presence::Visible {
            return [false; 4];
        }
        [self.edges[0].visible(), self.edges[1].visible(), self.edges[2].visible(), self.edges[3].visible()]
    }

    pub fn fill(&self) -> Option<Color> {
        if self.presence == Presence::Visible { self.fill } else { None }
    }

    /// How far each corner (top-left, top-right, bottom-right, bottom-left) rounds a box `w` by
    /// `h`: its radius when the corner is shown, no more than half the box's shorter side, and 0
    /// for a hidden corner or a hidden border.
    pub fn radii(&self, w: f64, h: f64) -> [f64; 4] {
        let most = (w.min(h) / 2.0).max(0.0);
        let shown = self.presence == Presence::Visible;
        self.corners.map(|c| if shown && c.presence == Presence::Visible && c.radius.is_finite() { c.radius.clamp(0.0, most) } else { 0.0 })
    }
}

/// Font properties as written on an element; `None` inherits from the ancestors.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FontSpec {
    pub typeface: Option<String>,
    pub size: Option<f64>,
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    pub underline: Option<bool>,
    pub color: Option<Color>,
    /// `fontHorizontalScale`, as a fraction (0.9 for `90%`).
    pub h_scale: Option<f64>,
}

/// A font with every property resolved.
#[derive(Clone, Debug, PartialEq)]
pub struct Font {
    pub typeface: String,
    pub size: f64,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub color: Color,
    /// Horizontal scale of the glyphs, as a fraction (1.0: as designed).
    pub h_scale: f64,
}

impl Default for Font {
    /// XFA's default font: Courier 10 pt.
    fn default() -> Self {
        Font { typeface: "Courier".into(), size: 10.0, bold: false, italic: false, underline: false, color: Color::BLACK, h_scale: 1.0 }
    }
}

impl Font {
    /// A named PostScript variant can supply a style that the template omits.
    /// Only match whole suffixes, so a word in the family name cannot change the style.
    /// Explicit weight and posture win, and unspecified properties still inherit.
    pub fn apply(&self, spec: &FontSpec) -> Font {
        let suffix = spec.typeface.as_deref().and_then(|name| name.rsplit_once('-')).map(|(_, style)| style);
        let (bold, italic) = match suffix.map(|s| s.strip_suffix("MT").unwrap_or(s)) {
            Some("Bold") => (true, false),
            Some("Italic" | "Oblique") => (false, true),
            Some("BoldItalic" | "BoldOblique") => (true, true),
            _ => (false, false),
        };
        Font {
            typeface: spec.typeface.clone().unwrap_or_else(|| self.typeface.clone()),
            size: spec.size.unwrap_or(self.size),
            bold: spec.bold.unwrap_or(bold || self.bold),
            italic: spec.italic.unwrap_or(italic || self.italic),
            underline: spec.underline.unwrap_or(self.underline),
            color: spec.color.unwrap_or(self.color),
            h_scale: spec.h_scale.unwrap_or(self.h_scale),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HAlign {
    #[default]
    Left,
    Center,
    Right,
    Justify,
}

impl HAlign {
    pub fn parse(s: Option<&str>) -> Option<HAlign> {
        match s.map(str::trim) {
            Some("left") => Some(HAlign::Left),
            Some("center") => Some(HAlign::Center),
            Some("right") => Some(HAlign::Right),
            Some("justify" | "justifyAll") => Some(HAlign::Justify),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum VAlign {
    #[default]
    Top,
    Middle,
    Bottom,
}

impl VAlign {
    pub fn parse(s: Option<&str>) -> Option<VAlign> {
        match s.map(str::trim) {
            Some("top") => Some(VAlign::Top),
            Some("middle") => Some(VAlign::Middle),
            Some("bottom") => Some(VAlign::Bottom),
            _ => None,
        }
    }
}

/// Which point of a positioned object's box its `x` and `y` give (`anchorType`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Anchor {
    /// Fraction of the width left of the point: 0 left, 0.5 centre, 1 right.
    pub h: f64,
    /// Fraction of the height above the point: 0 top, 0.5 middle, 1 bottom.
    pub v: f64,
}

impl Anchor {
    pub fn parse(s: Option<&str>) -> Anchor {
        let s = s.map(str::trim).unwrap_or("");
        let v = if s.starts_with("middle") {
            0.5
        } else if s.starts_with("bottom") {
            1.0
        } else {
            0.0
        };
        let h = if s.ends_with("Center") {
            0.5
        } else if s.ends_with("Right") {
            1.0
        } else {
            0.0
        };
        Anchor { h, v }
    }
}

/// Paragraph properties as written on an element; `None` inherits.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ParaSpec {
    pub h_align: Option<HAlign>,
    pub v_align: Option<VAlign>,
    pub line_height: Option<f64>,
    pub margin_left: Option<f64>,
    pub margin_right: Option<f64>,
    pub space_above: Option<f64>,
    pub space_below: Option<f64>,
    pub text_indent: Option<f64>,
    /// The margins and indent written in `%`; one set here wins over the length beside it.
    pub percents: Percents,
    /// The margins, indent and line height written against a font size the text does not set
    /// itself; one set here wins over the length beside it.
    pub ems: Ems,
    /// A unitless `line-height` set on an enclosing element, as a multiple of this element's own
    /// `font-size`: the line height under [`UnitlessLineHeight::Multiple`].
    pub line_height_rescaled: Option<f64>,
}

/// Rich-text paragraph values written against the font size (`1em`, a `line-height` of `1.5` or
/// `150%`) where the text sets no `font-size` of its own: multiples of the size of the font it
/// is drawn in, which only layout knows.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Ems {
    pub margin_left: Option<f64>,
    pub margin_right: Option<f64>,
    pub space_above: Option<f64>,
    pub space_below: Option<f64>,
    pub text_indent: Option<f64>,
    pub line_height: Option<f64>,
}

impl Ems {
    /// `spec`'s values over these, where `spec` gives no length in points or `%` instead.
    fn apply(&self, spec: &ParaSpec) -> Ems {
        let pick = |other: bool, em: Option<f64>, inherited: Option<f64>| if other { em } else { em.or(inherited) };
        let (p, e) = (&spec.percents, &spec.ems);
        Ems {
            margin_left: pick(spec.margin_left.is_some() || p.margin_left.is_some(), e.margin_left, self.margin_left),
            margin_right: pick(spec.margin_right.is_some() || p.margin_right.is_some(), e.margin_right, self.margin_right),
            space_above: pick(spec.space_above.is_some() || p.space_above.is_some(), e.space_above, self.space_above),
            space_below: pick(spec.space_below.is_some() || p.space_below.is_some(), e.space_below, self.space_below),
            text_indent: pick(spec.text_indent.is_some() || p.text_indent.is_some(), e.text_indent, self.text_indent),
            line_height: pick(spec.line_height.is_some(), e.line_height, self.line_height),
        }
    }
}

/// What a rich-text margin or first-line indent written in `%` is a percentage of. The XFA
/// text says a space's width (XFA 3.3 pp. 36-37); CSS, which XFA rich text otherwise follows,
/// says the width of the box the paragraph is set in (CSS 2.1 sections 8.3 and 16.1).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum PercentBasis {
    /// The width of the box the text is set in, as CSS reads it: the default.
    #[default]
    BoxWidth,
    /// The width of a space in the paragraph's font, as the XFA text reads it.
    SpaceWidth,
}

/// What becomes of a rich-text paragraph's `margin-bottom` and the next one's `margin-top`. CSS,
/// which XFA rich text follows, collapses them into the larger (CSS 2.1 section 8.3.1); the XFA
/// `para` element's own space above and below adds (XFA 3.3 p. 743), and the rich-text pages
/// (pp. 1190-1196) don't say which holds for margins.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum AdjacentMargins {
    /// The larger of the two, as CSS reads it: the default. A negative margin takes from it.
    #[default]
    Collapse,
    /// Both, one after the other, as the `para` element's space is.
    Add,
}

impl AdjacentMargins {
    /// The space between a margin `below` one paragraph and one `above` the next.
    pub fn between(self, below: f64, above: f64) -> f64 {
        match self {
            AdjacentMargins::Add => below + above,
            AdjacentMargins::Collapse => below.max(above).max(0.0) + below.min(above).min(0.0),
        }
    }
}

/// What a unitless rich-text `line-height` passes to an element inside that sets its own
/// `font-size`. CSS passes the number on, so it is a multiple of the inner font size (CSS 2.1
/// section 10.8.1); the XFA rich-text pages (XFA 3.3 pp. 1190-1196) list the property without
/// saying how it is inherited.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum UnitlessLineHeight {
    /// The number, times the inner element's font size, as CSS reads it: the default.
    #[default]
    Multiple,
    /// The length it came to at the font size of the element that set it.
    Length,
}

/// Paragraph margins and first-line indent given in `%` (100 is the whole [`PercentBasis`]).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Percents {
    pub margin_left: Option<f64>,
    pub margin_right: Option<f64>,
    pub space_above: Option<f64>,
    pub space_below: Option<f64>,
    pub text_indent: Option<f64>,
}

impl Percents {
    /// `spec`'s percentages over these, where `spec` gives no length in points or `em` instead.
    fn apply(&self, spec: &ParaSpec) -> Percents {
        let pick = |pt: Option<f64>, em: Option<f64>, pct: Option<f64>, inherited: Option<f64>| {
            if pt.is_some() || em.is_some() { pct } else { pct.or(inherited) }
        };
        let (p, e) = (&spec.percents, &spec.ems);
        Percents {
            margin_left: pick(spec.margin_left, e.margin_left, p.margin_left, self.margin_left),
            margin_right: pick(spec.margin_right, e.margin_right, p.margin_right, self.margin_right),
            space_above: pick(spec.space_above, e.space_above, p.space_above, self.space_above),
            space_below: pick(spec.space_below, e.space_below, p.space_below, self.space_below),
            text_indent: pick(spec.text_indent, e.text_indent, p.text_indent, self.text_indent),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Para {
    pub h_align: HAlign,
    pub v_align: VAlign,
    /// `None`: 1.15 × the font size.
    pub line_height: Option<f64>,
    pub margin_left: f64,
    pub margin_right: f64,
    pub space_above: f64,
    pub space_below: f64,
    pub text_indent: f64,
    /// Margins and indent in `%`, which win over the lengths above once resolved.
    pub percents: Percents,
    /// Margins, indent and line height in multiples of the font size, which win over the
    /// lengths above once resolved.
    pub ems: Ems,
    /// What [`Self::percents`] are of; set once for the whole layout.
    pub percent_basis: PercentBasis,
    /// How adjacent rich-text margins combine; set once for the whole layout.
    pub adjacent_margins: AdjacentMargins,
    /// What an inherited unitless `line-height` is; set once for the whole layout.
    pub unitless_line_height: UnitlessLineHeight,
}

impl Para {
    /// This paragraph with its `%` values made points: of `box_width`, or of `space` (a space's
    /// width in its font), as [`Self::percent_basis`] says; and its [`Self::ems`] made points
    /// against `font_size`, the size of the font it is drawn in.
    pub fn resolved(&self, box_width: f64, space: f64, font_size: f64) -> Para {
        let basis = match self.percent_basis {
            PercentBasis::BoxWidth => box_width,
            PercentBasis::SpaceWidth => space,
        };
        let points = |v: f64| v.is_finite().then(|| v.clamp(-100_000.0, 100_000.0));
        let em = |e: Option<f64>, pt: f64| e.and_then(|e| points(e * font_size)).unwrap_or(pt);
        let of = |pct: Option<f64>, pt: f64| pct.and_then(|n| points(n / 100.0 * basis)).unwrap_or(pt);
        let (p, e) = (self.percents, self.ems);
        Para {
            margin_left: of(p.margin_left, em(e.margin_left, self.margin_left)),
            margin_right: of(p.margin_right, em(e.margin_right, self.margin_right)),
            space_above: of(p.space_above, em(e.space_above, self.space_above)),
            space_below: of(p.space_below, em(e.space_below, self.space_below)),
            text_indent: of(p.text_indent, em(e.text_indent, self.text_indent)),
            line_height: e.line_height.and_then(|e| points(e * font_size)).filter(|h| *h > 0.0).or(self.line_height),
            percents: Percents::default(),
            ems: Ems::default(),
            ..self.clone()
        }
    }

    pub fn apply(&self, spec: &ParaSpec) -> Para {
        let rescaled = spec.line_height_rescaled.filter(|_| self.unitless_line_height == UnitlessLineHeight::Multiple);
        let mut ems = self.ems.apply(spec);
        if rescaled.is_some() {
            ems.line_height = None;
        }
        Para {
            h_align: spec.h_align.unwrap_or(self.h_align),
            v_align: spec.v_align.unwrap_or(self.v_align),
            line_height: rescaled.or(spec.line_height).or(self.line_height),
            margin_left: spec.margin_left.unwrap_or(self.margin_left),
            margin_right: spec.margin_right.unwrap_or(self.margin_right),
            space_above: spec.space_above.unwrap_or(self.space_above),
            space_below: spec.space_below.unwrap_or(self.space_below),
            text_indent: spec.text_indent.unwrap_or(self.text_indent),
            percents: self.percents.apply(spec),
            ems,
            percent_basis: self.percent_basis,
            adjacent_margins: self.adjacent_margins,
            unitless_line_height: self.unitless_line_height,
        }
    }
}

/// Where an object is drawn: on screen, when the form is printed, or both (see
/// [`Common::views`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Views {
    pub screen: bool,
    pub print: bool,
}

impl Views {
    /// On screen and in print: what an object with nothing to say is.
    pub const ALL: Views = Views { screen: true, print: true };

    /// Where an object inside a container drawn in `self` is drawn, when it alone would be drawn
    /// in `other`: only where both are.
    pub fn and(self, other: Views) -> Views {
        Views { screen: self.screen && other.screen, print: self.print && other.print }
    }

    /// Drawn somewhere.
    pub fn any(self) -> bool {
        self.screen || self.print
    }
}

impl Default for Views {
    /// On screen and in print.
    fn default() -> Self {
        Views::ALL
    }
}

/// What every container and leaf shares: name, box, presence, margins, border, text defaults.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Common {
    pub name: Option<String>,
    pub id: Option<String>,
    pub x: Option<f64>,
    pub y: Option<f64>,
    pub anchor: Anchor,
    /// Quarter turns counter-clockwise about the anchor (`rotate`), 0 to 3. Only a draw placed by
    /// position is turned.
    pub rotate: u8,
    pub w: Option<f64>,
    pub h: Option<f64>,
    pub min_w: Option<f64>,
    pub max_w: Option<f64>,
    pub min_h: Option<f64>,
    pub max_h: Option<f64>,
    pub presence: Presence,
    /// What `relevant` says about printing: `Some(true)` for `+print` (printed even when its
    /// presence hides it on screen), `Some(false)` for `-print` (never printed), `None` when it
    /// says nothing (printed as it is shown).
    pub relevant: Option<bool>,
    /// The first `relevant` token about a view other than print, which is left aside.
    pub relevant_other: Option<String>,
    pub margin: Margin,
    pub border: Option<Border>,
    pub font: FontSpec,
    pub para: ParaSpec,
    /// Table cells: how many columns this cell spans.
    pub col_span: usize,
    /// `<traversal>`: where Tab goes from here.
    pub traversal: Traversal,
    /// The object's own attributes and its property elements as the template writes them, for
    /// scripts to read (see [`Props`]). Shared: the live form's instances of the object and
    /// copies of the template point at the same tree.
    pub props: std::sync::Arc<Props>,
}

/// A container's or object's `<traversal>` links, as SOM references relative to it. Only the
/// two Tab follows are kept; the arrow-key ones (`up`, `down`, `left`, `right`, `back`) aren't.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Traversal {
    /// `operation="first"`: where Tab goes on entering a container.
    pub first: Option<String>,
    /// `operation="next"` (the default): where Tab goes after this object, or after the last
    /// stop inside a container.
    pub next: Option<String>,
}

/// What scripts read of an object's properties (XFA 3.3 ch. 3, "Properties vs. Children",
/// p. 78): the object's own attributes and the property elements the template gives it (border,
/// font, para, margin, ui, validate, occur, break, assist, format, value, bind, desc, extras, keep),
/// as written. Properties the template leaves out are not here: the scripting host supplies
/// their defaults.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Props {
    pub attrs: Vec<(String, String)>,
    pub elements: Vec<Prop>,
}

/// One property element: its tag, attributes, text (for elements that hold text, such as
/// `picture` or `toolTip`) and its own property elements.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Prop {
    pub tag: String,
    pub attrs: Vec<(String, String)>,
    pub text: Option<std::sync::Arc<str>>,
    pub children: Vec<Prop>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Node {
    Subform(Box<Subform>),
    Area(Box<Area>),
    Field(Box<Field>),
    Draw(Box<Draw>),
    ExclGroup(Box<ExclGroup>),
}

impl Common {
    /// Where the object itself is drawn, before what its containers say: on screen when it is
    /// visible, and in print when `relevant` says so (`+print` even when hidden or invisible,
    /// `-print` never), else when it is visible.
    pub fn views(&self) -> Views {
        let screen = self.presence == Presence::Visible;
        Views { screen, print: self.relevant.unwrap_or(screen) }
    }

    /// The top-left corner of a positioned box of `w` by `h`, from `x`, `y` and the anchor.
    pub fn top_left(&self, w: f64, h: f64) -> (f64, f64) {
        (self.x.unwrap_or(0.0) - w * self.anchor.h, self.y.unwrap_or(0.0) - h * self.anchor.v)
    }
}

impl Node {
    /// The box a positioned object of `w` by `h` stands in, in its parent: from `x`, `y` and the
    /// anchor, and for a draw, the only object that turns, turned about the anchor.
    pub fn standing_box(&self, w: f64, h: f64) -> Rect {
        let c = self.common();
        let (x, y) = c.top_left(w, h);
        let upright = Rect::new(x, y, w, h);
        if !matches!(self, Node::Draw(_)) {
            return upright;
        }
        let (ax, ay) = (c.x.unwrap_or(0.0), c.y.unwrap_or(0.0));
        let (left, top, right, bottom) = (x - ax, y - ay, x + w - ax, y + h - ay);
        // Counter-clockwise on a page whose y grows down, from the anchor.
        match c.rotate {
            1 => Rect::new(ax + top, ay - right, h, w),
            2 => Rect::new(ax - right, ay - bottom, w, h),
            3 => Rect::new(ax - bottom, ay + left, h, w),
            _ => upright,
        }
    }

    pub fn common(&self) -> &Common {
        match self {
            Node::Subform(s) => &s.common,
            Node::Area(a) => &a.common,
            Node::Field(f) => &f.common,
            Node::Draw(d) => &d.common,
            Node::ExclGroup(g) => &g.common,
        }
    }
}

pub(crate) struct SomIndices(Vec<usize>);

impl SomIndices {
    pub(crate) fn of(children: &[Node]) -> Self {
        let mut seen = std::collections::HashMap::new();
        SomIndices(
            children
                .iter()
                .map(|c| {
                    c.common().name.as_deref().map_or(0, |name| {
                        let n = seen.entry(name).or_insert(0);
                        *n += 1;
                        *n - 1
                    })
                })
                .collect(),
        )
    }

    pub(crate) fn at(&self, i: usize) -> usize {
        self.0.get(i).copied().unwrap_or(0)
    }
}

/// How often a subform occurs when no data drives it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Occur {
    pub min: usize,
    /// `None`: unbounded.
    pub max: Option<usize>,
    pub initial: usize,
}

impl Default for Occur {
    fn default() -> Self {
        Occur { min: 1, max: Some(1), initial: 1 }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Subform {
    pub common: Common,
    pub layout: Layout,
    pub children: Vec<Node>,
    /// `<event activity="…"><script>` on the subform (initialize, calculate, …).
    pub scripts: Vec<Script>,
    pub page_set: Option<PageSet>,
    pub occur: Occur,
    /// `<breakBefore targetType="pageArea">`: start on a new page.
    pub break_before_page: bool,
    pub break_after_page: bool,
    /// `<breakBefore target="…">` / `<break beforeTarget="…">`: named `pageArea` (or `#id`) to start on.
    pub break_before_target: Option<String>,
    /// `<breakAfter target="…">` / `<break afterTarget="…">`: named `pageArea` (or `#id`) to switch to after.
    pub break_after_target: Option<String>,
    /// `<overflow target="…">` / `<break overflowTarget="…">`: named `pageArea` (or `#id`) for overflow pages.
    pub overflow_target: Option<String>,
    /// Parsed from a `subformSet`: transparent to layout (XFA 3.3 p. 357), so in a flowing
    /// container its members are laid out among their parent's other children.
    pub set: bool,
    /// Tables: the width of each column.
    pub column_widths: Vec<f64>,
    /// `<overflow leader="…">` / `<break overflowLeader="…">`: the subforms (by name or `#id`,
    /// separated by spaces) that open each part after an overflow break. `Some("")` stops the
    /// subform inheriting its container's; `None` inherits it (XFA 3.3 pp. 322-325).
    pub overflow_leader: Option<String>,
    /// `<overflow trailer="…">` / `<break overflowTrailer="…">`: as [`Self::overflow_leader`], for
    /// the subforms that close each part before an overflow break.
    pub overflow_trailer: Option<String>,
    /// `<bookend leader="…">` / `<break bookendLeader="…">`: laid out as the subform's first
    /// content (XFA 3.3 pp. 317-318).
    pub bookend_leader: Option<String>,
    /// `<bookend trailer="…">` / `<break bookendTrailer="…">`: laid out as its last content.
    pub bookend_trailer: Option<String>,
    /// The subform has an `<occur>` element ([`Self::occur`] is otherwise its default).
    pub occur_given: bool,
    /// The subforms of its `<proto>` elements: never laid out where they are, but leaders and
    /// trailers can name them.
    pub protos: Vec<Node>,
    /// How `breakBefore` moves on, when [`Self::break_before_page`] is set.
    pub break_before_mode: BreakMode,
    /// How `breakAfter` moves on, when [`Self::break_after_page`] is set.
    pub break_after_mode: BreakMode,
}

/// How a `breakBefore` or `breakAfter` moves on (XFA 3.3, "Break to Empty pageArea or
/// contentArea", pp. 361-362).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BreakMode {
    /// `targetType="contentArea"`: to the next (or the named) content area, which on a page with
    /// several is the next column, rather than to a new page.
    pub content_area: bool,
    /// `startNew="1"`: a new page or content area even when the current one is empty or already
    /// the target.
    pub start_new: bool,
    /// `leader="…"`: a subform laid out round the break (XFA 3.3 pp. 314-317, 363-365), by name
    /// or `#id`. The legacy `<break>` has none.
    pub leader: Option<String>,
    /// `trailer="…"`.
    pub trailer: Option<String>,
}

/// A positioned group without a box of its own.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Area {
    pub common: Common,
    pub children: Vec<Node>,
}

/// A radio button group.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ExclGroup {
    pub common: Common,
    pub layout: Layout,
    pub fields: Vec<Field>,
    pub tooltip: Option<String>,
    pub scripts: Vec<Script>,
    /// One of the buttons must be chosen (`<validate nullTest="error">` on the group).
    pub required: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Ui {
    #[default]
    TextEdit,
    NumericEdit,
    DateTimeEdit,
    CheckButton,
    ChoiceList,
    Button,
    Signature,
    ImageEdit,
    Barcode,
    PasswordEdit,
    Unknown,
}

/// How a `<choiceList>` presents its items.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ChoiceList {
    /// `open="always"` or `"multiSelect"`: a list box that shows its items; else a drop-down.
    pub list_box: bool,
    /// `open="multiSelect"`: several items may be chosen (newline-separated in the data).
    pub multi: bool,
    /// `textEntry="1"`: the user may type a value that is not an item.
    pub editable: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Script {
    pub activity: String,
    pub text: String,
    /// FormCalc (the default language), not JavaScript.
    pub formcalc: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Access {
    #[default]
    Open,
    ReadOnly,
    Protected,
    NonInteractive,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Field {
    pub common: Common,
    pub ui: Ui,
    /// The border drawn by the widget itself (`<ui><textEdit><border>`), inside the field.
    pub ui_border: Option<Border>,
    pub ui_margin: Margin,
    /// Check buttons: the side of the square (default 10 pt) and whether it is round.
    pub check_size: Option<f64>,
    pub check_round: bool,
    pub multiline: bool,
    /// The field doesn't scroll in the direction its text runs out (`hScrollPolicy="off"` for one
    /// line, `vScrollPolicy="off"` for several): it takes no more text than it shows.
    pub no_scroll: bool,
    /// The field must be filled in (`<validate nullTest="error">`).
    pub required: bool,
    pub caption: Option<Caption>,
    pub value: Value,
    /// Check buttons: the on value then the off value; choice lists: the items as shown.
    pub items: Vec<String>,
    /// Choice lists: the bound values saved to the data (`<items save="1">`), one per shown
    /// item; empty when the shown text is the value.
    pub item_values: Vec<String>,
    /// Choice lists: how the list opens.
    pub choice: ChoiceList,
    pub max_chars: Option<usize>,
    pub tooltip: Option<String>,
    pub access: Access,
    /// The edit picture clause (`<ui>…<picture>`), e.g. `date{YYYY-MM-DD}`.
    pub picture: Option<String>,
    /// The data picture clause (`<bind>…<picture>`), e.g. `date{YYYYMMDD}`: how the value is
    /// written in the data. Without one, dates there are ISO.
    pub data_picture: Option<String>,
    /// `<event activity="…"><script>`: click, change, exit, initialize, …
    pub scripts: Vec<Script>,
    /// `<calculate><script>`: the value is the script's result.
    pub calculate: Option<Script>,
    /// `<validate><script>`: false (or an exception) shows `validate_message`; the value stays,
    /// as Acrobat marks the field invalid rather than reverting it.
    pub validate: Option<Script>,
    pub validate_message: Option<String>,
    /// Numeric fields (numericEdit, or a decimal/integer/float value) give scripts numbers.
    pub numeric: bool,
    /// Its value is a time of day (`<value><time/>`), held in the data as `HH:MM:SS`.
    pub time: bool,
    /// The display picture clause (`<format><picture>`), e.g. `date{YYYYMMDD}`: how the value
    /// shows when not being edited, and what scripts read as `formattedValue` (a time picture
    /// only on a date-time field: other fields show a time as it is; a time field without a usable
    /// one shows in its edit picture, as scripts read it too).
    pub display_picture: Option<String>,
    /// Its bind is `match="global"` or has an explicit data reference (`ref`): the copies of the
    /// field that have its data path share one data node. The reference is not resolved. On a
    /// page area, such a field shows the same value on each page made from it (XFA 3.3, "Page
    /// Background").
    pub data_shared: bool,
    /// The text of an explicit data reference (`<bind ref="…"/>`), trimmed; `None` for a bind
    /// without one (`match="global"` alone). Two fields share a node only when their binds name
    /// the same one. The reference is kept as written, not resolved.
    pub data_ref: Option<String>,
    /// `<bind match="none">`: the field takes no part in data binding, so no data node fills it
    /// (XFA 3.3 p. 194).
    pub data_unbound: bool,
    /// `<keep intact="contentArea">` or `"pageArea"`: a page break doesn't split the field (XFA 3.3
    /// p. 292). A field's default is `none`.
    pub keep_intact: bool,
}

impl Field {
    /// Whether data can fill the field: a nameless field or one bound with `match="none"` takes
    /// no part in data binding (XFA 3.3 p. 194), so its text is the template's.
    pub(crate) fn binds_data(&self) -> bool {
        self.common.name.is_some() && !self.data_unbound
    }

    /// Whether the page shows this field's data as drawn text rather than in a widget: a bound
    /// non-interactive text, numeric, date or list field. Other kinds keep the template's
    /// value: an image field's data is drawn as its picture, and a password's must not be drawn
    /// in the clear.
    pub(crate) fn draws_data_as_text(&self) -> bool {
        self.access == Access::NonInteractive
            && self.binds_data()
            && matches!(self.ui, Ui::TextEdit | Ui::NumericEdit | Ui::DateTimeEdit | Ui::ChoiceList)
    }

    /// Whether the text can determine this field's height.
    pub(crate) fn grows_with_text(&self) -> bool {
        self.ui == Ui::TextEdit && self.multiline && self.common.h.is_none()
    }

    /// Whether a page break may split the field (XFA 3.3 pp. 291–292): text splits between its
    /// lines, and a field's `keep intact` is `none` unless it says otherwise. Only a multi-line
    /// text field that grows with its text is split.
    pub(crate) fn splits_at_page_break(&self) -> bool {
        self.grows_with_text() && !self.keep_intact
    }

    /// A choice list's value as saved to the data: an item's shown text becomes its saved
    /// value (an editable list keeps typed text); several values stay on separate lines.
    /// Other fields keep `v`.
    pub fn saved_value(&self, v: &str) -> String {
        if self.ui != Ui::ChoiceList {
            return v.to_string();
        }
        // The data holds saved values: one of those is itself, even when another item shows
        // the same text (Designer's "specify item values" lists often show 0, 1, 2 and save
        // 1, 2, 3).
        let saved = |one: &str| {
            if self.item_values.is_empty() || self.item_values.iter().any(|s| s == one) {
                return one.to_string();
            }
            self.items.iter().position(|shown| shown == one).and_then(|i| self.item_values.get(i)).cloned().unwrap_or_else(|| one.to_string())
        };
        if self.choice.multi {
            // Each value once, and never more than there are items.
            let mut out: Vec<String> = Vec::new();
            for l in v.lines().map(str::trim).filter(|l| !l.is_empty()) {
                let s = saved(l);
                if !out.contains(&s) {
                    out.push(s);
                }
                if out.len() >= self.items.len().max(1) {
                    break;
                }
            }
            out.join("\n")
        } else {
            // One value: the first line, should the data hold several.
            saved(v.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or(""))
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Draw {
    pub common: Common,
    pub value: Value,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Value {
    #[default]
    Empty,
    Text(String),
    Rich(RichText),
    Image {
        content_type: String,
        data: Vec<u8>,
        /// Where the template links the picture from (`href`), when it does: its data is then
        /// found in the PDF ([`crate::linked_images`]).
        href: Option<String>,
    },
    /// A diagonal line through the box: `\` (top-left to bottom-right) or `/`.
    Line {
        slope_up: bool,
        edge: Edge,
    },
    Rectangle(Box<Border>),
}

impl Value {
    pub fn is_empty(&self) -> bool {
        match self {
            Value::Empty => true,
            Value::Text(t) => t.trim().is_empty(),
            Value::Rich(r) => r.paragraphs.iter().all(|p| p.runs.iter().all(|r| r.text.trim().is_empty() && r.embed.is_none())),
            _ => false,
        }
    }

    /// The plain text of a text or rich value.
    pub fn plain(&self) -> Option<String> {
        match self {
            Value::Text(t) => Some(t.clone()),
            Value::Rich(r) => Some(r.plain()),
            _ => None,
        }
    }
}

/// Rich text (`exData` with XHTML): paragraphs of styled runs.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RichText {
    pub paragraphs: Vec<Paragraph>,
}

impl RichText {
    pub fn plain(&self) -> String {
        self.paragraphs.iter().map(|p| p.runs.iter().map(|r| r.text.as_str()).collect::<String>()).collect::<Vec<_>>().join("\n")
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Paragraph {
    pub runs: Vec<Run>,
    /// What the XHTML paragraph's `style` sets: alignment, margins, first-line indent, line
    /// height and the space above and below. `None` takes the container's `para`.
    pub para: ParaSpec,
    /// Started by a `br` inside an XHTML paragraph: its lines go on from the paragraph before,
    /// with no first-line indent and no space between them.
    pub line_break: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Run {
    pub text: String,
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    pub underline: Option<bool>,
    pub size: Option<f64>,
    /// `xfa-font-horizontal-scale`, as a fraction.
    pub h_scale: Option<f64>,
    /// A floating field embedded in the text (`xfa:embed="#id"`), shown by its value.
    pub embed: Option<String>,
    /// Where the text links to (`<a href="…">`), as the template writes it: shared by every run
    /// of the link's text, not copied.
    pub link: Option<std::sync::Arc<str>>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Placement {
    #[default]
    Left,
    Right,
    Top,
    Bottom,
    Inline,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Caption {
    pub placement: Placement,
    /// Space set aside for the caption along its placement axis.
    pub reserve: Option<f64>,
    pub presence: Presence,
    pub value: Value,
    pub font: FontSpec,
    pub para: ParaSpec,
}

/// A rectangle in points, top-left based.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub fn new(x: f64, y: f64, w: f64, h: f64) -> Rect {
        Rect { x, y, w, h: h.max(0.0) }
    }

    pub fn right(&self) -> f64 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f64 {
        self.y + self.h
    }

    pub fn inset(&self, m: &Margin) -> Rect {
        Rect::new(self.x + m.left, self.y + m.top, (self.w - m.horizontal()).max(0.0), (self.h - m.vertical()).max(0.0))
    }
}

/// The master pages.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PageSet {
    pub areas: Vec<PageArea>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PageArea {
    pub name: Option<String>,
    pub id: Option<String>,
    pub width: f64,
    pub height: f64,
    /// Where flowed content goes, in order.
    pub content: Vec<Rect>,
    /// The `name` and `id` of each content area, in step with [`Self::content`], for breaks that
    /// target one.
    pub content_names: Vec<(Option<String>, Option<String>)>,
    /// Draws and fields printed on every page that uses this master.
    pub items: Vec<Node>,
    /// How many pages may use this master (`None`: unbounded).
    pub occur_max: Option<usize>,
    /// How many pages must use this master: a layout that ends with fewer adds pages for it.
    /// Zero without an `<occur>`.
    pub occur_min: usize,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Template {
    pub root: Subform,
    /// Fields that compute the page number or the page count on layout, by `id`, so text that
    /// embeds them can show the numbers.
    pub page_roles: Vec<(String, PageRole)>,
    /// The `id`s of the fields some rich text embeds (`xfa:embed="#id"`, XFA 3.3 p. 1222): a new
    /// value in one changes text shown elsewhere, so the form is laid out again.
    pub embedded: std::collections::BTreeSet<String>,
    /// The data paths of those fields, by name alone (any instance of a repeating subform), as
    /// a script writes them: a write there changes text shown elsewhere.
    pub embedded_paths: std::collections::BTreeSet<Vec<String>>,
    /// The subform and subform-set `#id`s and names the template as written declares more than
    /// once. Copies a prototype reference makes of one declaration are not counted, so a lookup
    /// can tell them from separate declarations that happen to be equal. A subform that both
    /// uses a prototype and repeats its name or `#id` counts as a second declaration, so a lookup
    /// warns rather than picks one. Names count too, so two equal subforms of one name in
    /// different places are two declarations.
    pub declared_twice: std::collections::BTreeSet<String>,
    /// The data paths of fields whose data the page draws as text, not in a widget
    /// ([`Field::draws_data_as_text`]), by name alone: a write there changes text on the page.
    pub drawn_paths: std::collections::BTreeSet<Vec<String>>,
    /// What a user of the template keeps for as long as it lives (see [`TemplateCache`]).
    pub cache: TemplateCache,
}

/// Room for one value a user of a template keeps alongside it for as long as the template
/// lives, and drops with it (the engine keeps the script engine's copies of the property trees
/// here, so they go when the form is closed). Not part of the template: a clone starts empty,
/// and two caches always compare equal.
#[derive(Default)]
pub struct TemplateCache(std::sync::OnceLock<Box<dyn std::any::Any + Send + Sync>>);

impl TemplateCache {
    /// The value kept here, made by `make` the first time; `None` when a value of another type
    /// was kept first.
    pub fn get_or_init<T: std::any::Any + Send + Sync>(&self, make: impl FnOnce() -> T) -> Option<&T> {
        self.0.get_or_init(|| Box::new(make())).downcast_ref()
    }
}

impl Clone for TemplateCache {
    fn clone(&self) -> Self {
        TemplateCache::default()
    }
}

impl PartialEq for TemplateCache {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl std::fmt::Debug for TemplateCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TemplateCache")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageRole {
    Number,
    Count,
}
