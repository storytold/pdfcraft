use super::{Arc, Face, HAlign, Rect, Span, Views};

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
        dashed: bool,
    },
    /// A box whose corners reach along its edges: its fill, edges and corners ([`Cornered`]).
    Cornered(Box<Cornered>),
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

/// A line's width, colour and whether it is dashed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pen {
    pub width: f64,
    pub color: [f64; 3],
    pub dashed: bool,
}

/// One corner of a [`Cornered`] box.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CornerShape {
    /// How far the corner reaches along the edges, at most half the box's shorter side.
    pub radius: f64,
    /// A quarter circle, rather than a right angle.
    pub round: bool,
    /// Turned into the box: a square notch, or a curve centred on the box's corner.
    pub inverted: bool,
    /// Its line, when the corner is shown.
    pub line: Option<Pen>,
}

/// A box with corners of its own ([`Item::Cornered`]): its fill follows the corners' shapes,
/// each shown edge runs between its two corners, and each shown corner is drawn with its own
/// line, all inside the box.
#[derive(Clone, Debug, PartialEq)]
pub struct Cornered {
    pub rect: Rect,
    /// Top-left, top-right, bottom-right and bottom-left.
    pub corners: [CornerShape; 4],
    pub fill: Option<[f64; 3]>,
    /// Top, right, bottom and left: each shown edge's line.
    pub edges: [Option<Pen>; 4],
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
