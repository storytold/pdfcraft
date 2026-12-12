use super::{Arc, Face, HAlign, Rect, Span, Views};
use crate::model::{Cap, Stroke};

/// How far below its baseline an underline is drawn, in the text's size: an underline is the
/// level line pushed just before its span, this far below it (the PDF writer tells it apart from
/// a rule by this).
pub(crate) const UNDERLINE_DROP: f64 = 0.1;

#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    Fill {
        rect: Rect,
        color: [f64; 3],
    },
    Line {
        from: (f64, f64),
        to: (f64, f64),
        width: f64,
        color: [f64; 3],
        dash: Dash,
        cap: Cap,
    },
    /// A filled polygon, its points in page coordinates from the top left.
    Polygon {
        points: Vec<(f64, f64)>,
        color: [f64; 3],
    },
    /// A box with rounded (or inverted) corners: its fill, and its edge drawn inside it.
    Rounded(Box<Rounded>),
    Text(Span),
    Image {
        rect: Rect,
        data: Arc<Vec<u8>>,
        content_type: String,
    },
    Widget(Box<Widget>),
    /// An item drawn only on screen or only in print (XFA `relevant`, `presence`): written in an
    /// optional content group whose usage says so.
    Only {
        views: Views,
        item: Box<Item>,
    },
    /// A draw turned about its anchor.
    Turned(Box<Turned>),
}

/// The dash of a line or an edge (XFA 3.3, "The edge element", `stroke`, p. 688).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Dash {
    #[default]
    Solid,
    Dashed,
    Dotted,
    DashDot,
    DashDotDot,
}

impl Dash {
    /// The dash of an edge stroked `stroke`: a shaded stroke is drawn solid.
    pub fn of(stroke: Stroke) -> Dash {
        match stroke {
            Stroke::Dashed => Dash::Dashed,
            Stroke::Dotted => Dash::Dotted,
            Stroke::DashDot => Dash::DashDot,
            Stroke::DashDotDot => Dash::DashDotDot,
            _ => Dash::Solid,
        }
    }

    /// One period of the pattern as it shows, on and off in turn, in widths of the line: empty
    /// when solid. A dot is as long as the line is wide, a dash three dots, and every gap one and
    /// a half widths, so the marks read apart at any width and a dash never passes for a dot.
    pub fn pattern(self) -> &'static [f64] {
        const DASH: f64 = 3.0;
        const DOT: f64 = 1.0;
        const GAP: f64 = 1.5;
        match self {
            Dash::Solid => &[],
            Dash::Dashed => &[DASH, GAP],
            Dash::Dotted => &[DOT, GAP],
            Dash::DashDot => &[DASH, GAP, DOT, GAP],
            Dash::DashDotDot => &[DASH, GAP, DOT, GAP, DOT, GAP],
        }
    }
}

/// A draw turned about its anchor ([`Item::Turned`]). It stays one item, so a page break doesn't
/// cut it, and what it holds is written unturned under one matrix.
#[derive(Clone, Debug, PartialEq)]
pub struct Turned {
    /// The point it turns about.
    pub about: (f64, f64),
    /// Quarter turns counter-clockwise, 1 to 3.
    pub quarters: u8,
    /// Top and bottom of its box once turned.
    pub extent: (f64, f64),
    /// The draw as it stands before turning.
    pub items: Vec<Item>,
}

/// A rounded 3-D edge's greys, as a square box's bevel has them: the outer half of the edge in
/// `outer`, the inner half in `upper` and `lower`. Each pair's first grey lies above the top-right
/// to bottom-left diagonal of `frame`, its second below it. `frame` is the whole box, so the parts
/// of a box a page break cuts keep its diagonal.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tones {
    pub upper: [f64; 3],
    pub lower: [f64; 3],
    pub outer: ([f64; 3], [f64; 3]),
    pub frame: Rect,
}

/// A box with rounded corners ([`Item::Rounded`]).
#[derive(Clone, Debug, PartialEq)]
pub struct Rounded {
    pub rect: Rect,
    /// Top-left, top-right, bottom-right and bottom-left radii, each at most half the box's
    /// shorter side.
    pub radii: [f64; 4],
    /// Corners whose curve goes into the box rather than around it, in the same order.
    pub inverted: [bool; 4],
    pub fill: Option<[f64; 3]>,
    /// The edge: its width, colour and dash.
    pub edge: Option<(f64, [f64; 3], Dash)>,
    /// A 3-D edge's two greys, stroked in place of its colour.
    pub tones: Option<Tones>,
    /// A page break cut the box here: that side has no edge, and its corners are square.
    pub open_top: bool,
    pub open_bottom: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum WidgetKind {
    Text,
    /// A text field whose characters are shown as asterisks.
    Password,
    /// A drop-down (`list_box` false) or list box: `options` are (saved value, shown text).
    Choice {
        options: Vec<(String, String)>,
        list_box: bool,
        multi: bool,
        editable: bool,
    },
    /// A signature field, to be signed in the app.
    Signature,
    /// An image field: a push button that picks a picture (the picture itself is page content).
    Image,
    /// A date field with its Acrobat format pattern (`yyyy-mm-dd`).
    Date(String),
    /// A time field (#8411) with its Acrobat time pattern (`h:MM tt`): it holds the time in that
    /// pattern, and the data holds it canonically (`HH:MM:SS`).
    Time(String),
    CheckBox {
        on: String,
        round: bool,
    },
    Radio {
        group: String,
        on: String,
        round: bool,
    },
    Button {
        caption: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BorderShape {
    None,
    Full,
    Underline,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WidgetBorder {
    pub color: Option<[f64; 3]>,
    pub fill: Option<[f64; 3]>,
    pub shape: BorderShape,
    pub width: f64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Reset,
    Print,
    SaveAs,
    Url(String),
    /// Any other click script: run by the XFA scripting engine.
    Script(String),
}

/// An interactive field to create as an AcroForm widget.
#[derive(Clone, Debug, PartialEq)]
pub struct Widget {
    pub rect: Rect,
    pub kind: WidgetKind,
    /// The PDF field name (unique in the form, no periods).
    pub name: String,
    /// The template's scripting object model path, for data round trips.
    pub som: String,
    pub tooltip: Option<String>,
    pub face: Face,
    pub h_align: HAlign,
    pub multiline: bool,
    pub max_chars: Option<usize>,
    pub read_only: bool,
    pub border: WidgetBorder,
    /// The field's value: saved (bound) values for choice lists, newline-separated when several.
    pub value: Option<String>,
    /// The template's default value (what a reset restores); data values are not defaults.
    pub default: Option<String>,
    pub action: Option<Action>,
    /// Check boxes: the on and off values of the data; radio buttons: the on value.
    pub items: Vec<String>,
    /// A text field that doesn't scroll: it takes no more text than it shows (`DoNotScroll`).
    pub no_scroll: bool,
    /// Date and time fields: the Acrobat pattern of the display picture (`<format><picture>`), how
    /// the value shows when it isn't being typed in. `None`: as the edit pattern writes it.
    pub display_date: Option<String>,
    /// Where the field is shown: on screen, in print, or both (its annotation flags).
    pub views: Views,
    /// The field must be filled in (`Required`); a radio button, when its group must be.
    pub required: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Page {
    pub width: f64,
    pub height: f64,
    pub items: Vec<Item>,
    /// The name of the page area the page was made from (`None` for an unnamed one).
    pub area: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Form {
    pub pages: Vec<Page>,
    pub fields: usize,
    pub warnings: Vec<String>,
}
