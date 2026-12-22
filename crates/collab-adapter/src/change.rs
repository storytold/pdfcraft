//! The merge-class change mapping both ways, with the wire names the branch asserts stable.
//!
//! Increment 1 has no envelope, so a change carries its own address: a comment's `/NM` and a
//! page's index. The branch's operation body is the same JSON minus the envelope: `action` is the
//! stable name, `shape`/`style`/`contents`/`author` are an `annotation.add`, and the reply's
//! parent travels as `parent` because there is no target object to carry it yet. The structural
//! page changes are here because the ported cases need them; their page copy is base64 in the body
//! (`page.insert`, `page.restore`), exactly as the branch sends it.
//!
//! A `Texts` change is a whole string: `annotation.set_contents` and `field.set_value`. A change
//! the projection cannot represent is refused here, before the document changes.

use pdfcraft_engine::{BorderShape, BoxSpec, LineEnding, Markup, NoteIcon, PageBox, ReviewState, Shape, StampKind, Style};
use serde_json::{Map, Value, json};

use crate::apply::AdapterError;
use crate::schema::{Kind, PdfSchema, Property};

/// The conflict class the branch assigns to a change: a comment or a field merges into the head,
/// a page change is ordered and exclusive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChangeClass {
    Merge,
    Structural,
}

/// The shape of a new comment, as the branch's `ShapeWire` tags it.
#[derive(Clone, Debug, PartialEq)]
pub enum Mark {
    Note {
        at: [f64; 2],
        icon: NoteIcon,
    },
    TextMarkup {
        markup: Markup,
        quads: Vec<[f64; 8]>,
    },
    Rectangle {
        rect: [f64; 4],
    },
    Oval {
        rect: [f64; 4],
    },
    /// A line, with its `/LE` endings (increment 1.16).
    Line {
        from: [f64; 2],
        to: [f64; 2],
        start: LineEnding,
        end: LineEnding,
    },
    /// Freehand strokes, the Draw tool's ink (increment 1.16).
    Ink {
        strokes: Vec<Vec<[f64; 2]>>,
    },
    /// A rubber stamp from the palette, with a dynamic stamp's `by` line (increment 1.16).
    Stamp {
        rect: [f64; 4],
        stamp: StampKind,
        by: Option<String>,
    },
    /// A text box (FreeText) showing the comment's contents (increment 1.17).
    TextBox {
        rect: [f64; 4],
        font_size: f64,
    },
}

impl Mark {
    /// The engine's description of the shape.
    pub fn to_shape(&self) -> Shape {
        match self {
            Self::Note { at, icon } => Shape::Note { at: *at, icon: *icon },
            Self::TextMarkup { markup, quads } => Shape::TextMarkup { kind: *markup, quads: quads.clone() },
            Self::Rectangle { rect } => Shape::Rectangle { rect: *rect },
            Self::Oval { rect } => Shape::Oval { rect: *rect },
            Self::Line { from, to, start, end } => Shape::Line { from: *from, to: *to, start: *start, end: *end },
            Self::Ink { strokes } => Shape::Ink { strokes: strokes.clone() },
            Self::Stamp { rect, stamp, by } => Shape::Stamp { rect: *rect, stamp: *stamp, by: by.clone() },
            Self::TextBox { rect, font_size } => Shape::TextBox { rect: *rect, font_size: *font_size },
        }
    }

    /// Refuse a mark over the model's bounds before it reaches the wire: the reader of a body
    /// enforces the same limits, and a local mark must fail here so every replica refuses alike.
    pub fn check(&self) -> Result<(), AdapterError> {
        match self {
            Self::TextMarkup { quads, .. } => PdfSchema::check_count(Kind::Annotation, Property::Quads, quads.len()),
            Self::Ink { strokes } => {
                PdfSchema::check_count(Kind::Annotation, Property::Strokes, strokes.len())?;
                let points: usize = strokes.iter().map(Vec::len).sum();
                PdfSchema::check_count(Kind::Annotation, Property::Points, points)
            }
            Self::Stamp { by: Some(by), .. } => PdfSchema::check_bytes(Kind::Annotation, Property::StampText, by),
            Self::TextBox { font_size, .. } => PdfSchema::check_font_size(*font_size),
            _ => Ok(()),
        }
    }
}

/// The style properties the increment carries: the rest of `Style` keeps the engine's default for
/// the shape. A body that names another style property is refused, not silently dropped.
///
/// Increment 1.17 adds a fill, a border colour and a border shape, so a text box and a filled
/// rectangle or oval cross the wire as the window draws them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StyleOverride {
    pub color: Option<[f64; 3]>,
    pub opacity: Option<f64>,
    pub width: Option<f64>,
    /// An interior fill (a text box's background); `None` keeps the shape's default.
    pub fill: Option<[f64; 3]>,
    /// A text box's border colour where it differs from the text's.
    pub border_color: Option<[f64; 3]>,
    /// A text box's border shape (the engine default is a rectangle).
    pub border_shape: Option<BorderShape>,
}

impl StyleOverride {
    /// The engine style: the shape's default with the named properties over it.
    pub fn apply(&self, shape: &Shape) -> Style {
        let mut style = Style::default_for(shape);
        if let Some(color) = self.color {
            style.color = color;
        }
        if let Some(opacity) = self.opacity {
            style.opacity = opacity;
        }
        if let Some(width) = self.width {
            style.width = width;
        }
        if let Some(fill) = self.fill {
            style.fill = Some(fill);
        }
        if let Some(border_color) = self.border_color {
            style.border_color = Some(border_color);
        }
        if let Some(border_shape) = self.border_shape {
            style.border_shape = border_shape;
        }
        style
    }
}

/// One change of the PDF model.
#[derive(Clone, Debug, PartialEq)]
pub enum PdfChange {
    /// A new comment, written with this `/NM`.
    AddAnnotation { name: String, page: usize, mark: Mark, style: StyleOverride, contents: String, author: String },
    /// A comment's text, whole: the resolved write the `Texts` path puts back into a replica.
    SetAnnotationContents { name: String, text: String },
    /// A reply, or a review-status reply when `state` is set.
    Reply { name: String, parent: String, text: Option<String>, author: String, state: Option<ReviewState> },
    /// Delete a comment; the accepted change keeps a copy for the undo.
    DeleteAnnotation { name: String },
    /// Put a deleted comment back: by the copy token the server kept, or by the body the room
    /// broadcast (a replica has the body, not the token).
    RestoreAnnotation { copy: Option<String>, body: Option<Value> },
    /// A form field's value, whole: the resolved write the `Texts` path puts back into a replica.
    SetFieldValue { name: String, value: String },
    /// The rotation of one or more pages, one ordered change.
    RotatePages { pages: Vec<usize>, degrees: i64 },
    /// Delete pages; the accepted change keeps a copy of each for the undo.
    DeletePages { pages: Vec<usize> },
    /// Insert a one-page copy at `at` (the page count appends).
    InsertPage { at: usize, copy: Vec<u8> },
    /// Insert copies of `pages` at `at`, or right after the last of them.
    DuplicatePages { pages: Vec<usize>, at: Option<usize> },
    /// Put a deleted page back: by the server's token, or with the bytes the room broadcast.
    RestorePage { at: usize, copy: Option<String>, page_copy: Option<Vec<u8>> },
    /// Insert a copy of page template `name` at `at` (clamped to the end), as `Template.spawn`
    /// adds it (increment 1.17).
    SpawnTemplate { name: String, at: usize, rename: bool },
    /// Show a page template at the end of the document, or take its page out again
    /// (`Template.hidden`, increment 1.17).
    SetTemplateHidden { name: String, hidden: bool },
    /// Revise a template's own page: what it shows becomes page 0 of `copy`, as Replace Pages
    /// does for a document page, naming the template rather than spawning a copy
    /// (increment 1.19).
    ReviseTemplate { name: String, copy: Vec<u8> },
    /// Replace the content of `pages` with `src_pages` of another PDF; the replaced pages keep
    /// their links, comments and bookmarks (increment 1.17).
    ReplacePages { pages: Vec<usize>, name: String, bytes: Vec<u8>, src_pages: Vec<usize> },
    /// Move `pages` to position `to`, clamped to the end: one ordered change, in the order the
    /// pages have now (increment 1.18).
    MovePages { pages: Vec<usize>, to: usize },
    /// Reverse `pages` among the positions they occupy; nothing else moves (increment 1.18).
    ReversePages { pages: Vec<usize> },
    /// Insert an empty page `width × height` points at `at` (clamped to the end, increment 1.18).
    InsertBlankPage { at: usize, width: f64, height: f64 },
    /// Set one page box on `pages`; the box each page had before is kept for the undo
    /// (increment 1.18).
    SetPageBox { pages: Vec<usize>, which: PageBox, spec: BoxSpec },
}

impl PdfChange {
    /// The stable wire name of the change.
    pub const fn action(&self) -> &'static str {
        match self {
            Self::AddAnnotation { .. } => "annotation.add",
            Self::SetAnnotationContents { .. } => "annotation.set_contents",
            Self::Reply { .. } => "annotation.reply",
            Self::DeleteAnnotation { .. } => "annotation.delete",
            Self::RestoreAnnotation { .. } => "annotation.restore",
            Self::SetFieldValue { .. } => "field.set_value",
            Self::RotatePages { .. } => "page.rotate",
            Self::DeletePages { .. } => "page.delete",
            Self::InsertPage { .. } => "page.insert",
            Self::DuplicatePages { .. } => "page.duplicate",
            Self::RestorePage { .. } => "page.restore",
            Self::SpawnTemplate { .. } => "page.template.spawn",
            Self::SetTemplateHidden { .. } => "page.template.hidden",
            Self::ReviseTemplate { .. } => "page.template.revise",
            Self::ReplacePages { .. } => "page.replace",
            Self::MovePages { .. } => "page.move",
            Self::ReversePages { .. } => "page.reverse",
            Self::InsertBlankPage { .. } => "page.insert_blank",
            Self::SetPageBox { .. } => "page.box",
        }
    }

    /// Merge or structural, as the room assigns it.
    pub const fn class(&self) -> ChangeClass {
        match self {
            Self::AddAnnotation { .. }
            | Self::SetAnnotationContents { .. }
            | Self::Reply { .. }
            | Self::DeleteAnnotation { .. }
            | Self::RestoreAnnotation { .. }
            | Self::SetFieldValue { .. } => ChangeClass::Merge,
            Self::RotatePages { .. }
            | Self::DeletePages { .. }
            | Self::InsertPage { .. }
            | Self::DuplicatePages { .. }
            | Self::RestorePage { .. }
            | Self::SpawnTemplate { .. }
            | Self::SetTemplateHidden { .. }
            | Self::ReviseTemplate { .. }
            | Self::ReplacePages { .. }
            | Self::MovePages { .. }
            | Self::ReversePages { .. }
            | Self::InsertBlankPage { .. }
            | Self::SetPageBox { .. } => ChangeClass::Structural,
        }
    }

    /// Whether this is an annotation change: what a commenter may submit. A form value is a
    /// merge-class change but not an annotation, so a commenter may not write one.
    pub const fn is_annotation(&self) -> bool {
        !matches!(self, Self::SetFieldValue { .. }) && matches!(self.class(), ChangeClass::Merge)
    }

    /// Refuse a change over the model's bounds before it reaches the wire or the relay: a local
    /// change fails exactly where a body read from the wire would.
    pub fn check(&self) -> Result<(), AdapterError> {
        match self {
            Self::AddAnnotation { mark, .. } => mark.check(),
            Self::RotatePages { pages, .. } | Self::DeletePages { pages } | Self::DuplicatePages { pages, .. } | Self::MovePages { pages, .. } => {
                named_pages(pages)
            }
            Self::SetPageBox { pages, which, spec } => {
                named_pages(pages)?;
                if *which == PageBox::Media && matches!(spec, BoxSpec::Remove) {
                    return Err(AdapterError::Invalid("the media box can't be removed".into()));
                }
                match spec {
                    BoxSpec::Remove => Ok(()),
                    BoxSpec::Rect(rect) => PdfSchema::check_box_rect(*rect),
                    BoxSpec::Margins(margins) => PdfSchema::check_margins(*margins),
                }
            }
            Self::ReversePages { pages } => {
                named_pages(pages)?;
                let mut slots = pages.clone();
                slots.sort_unstable();
                slots.dedup();
                if slots.len() < 2 {
                    return Err(AdapterError::Invalid("reversing needs at least two pages".into()));
                }
                Ok(())
            }
            Self::InsertBlankPage { width, height, .. } => PdfSchema::check_page_size(*width, *height),
            Self::SpawnTemplate { name, .. } | Self::SetTemplateHidden { name, .. } => PdfSchema::check_bytes(Kind::Document, Property::Name, name),
            Self::ReviseTemplate { name, copy } => {
                PdfSchema::check_bytes(Kind::Document, Property::Name, name)?;
                PdfSchema::check_len(Kind::Page, Property::PageCopy, copy.len())?;
                if !copy.starts_with(b"%PDF-") {
                    return Err(AdapterError::Invalid("a template revision must come from a PDF file".into()));
                }
                Ok(())
            }
            Self::ReplacePages { pages, name, bytes, src_pages } => {
                PdfSchema::check_bytes(Kind::Document, Property::Name, name)?;
                PdfSchema::check_len(Kind::Page, Property::PageCopy, bytes.len())?;
                if !bytes.starts_with(b"%PDF-") {
                    return Err(AdapterError::Invalid("a replaced page must come from a PDF file".into()));
                }
                if pages.is_empty() || src_pages.is_empty() {
                    return Err(AdapterError::Invalid("a replace change names no page".into()));
                }
                if pages.len() != src_pages.len() {
                    return Err(AdapterError::Invalid("every replaced page needs one source page".into()));
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// Read a change from its JSON body.
    pub fn from_value(value: &Value) -> Result<Self, AdapterError> {
        let action = value.get("action").and_then(Value::as_str).ok_or(AdapterError::Missing("action"))?;
        match action {
            "annotation.add" => add_from(value),
            "annotation.set_contents" => Ok(Self::SetAnnotationContents {
                name: bounded_text(value, "nm", Kind::Annotation, Property::Name)?,
                text: bounded_text(value, "text", Kind::Annotation, Property::Contents)?,
            }),
            "annotation.reply" => reply_from(value),
            "annotation.delete" => Ok(Self::DeleteAnnotation { name: bounded_text(value, "nm", Kind::Annotation, Property::Name)? }),
            "annotation.restore" => restore_from(value),
            "field.set_value" => Ok(Self::SetFieldValue {
                name: bounded_text(value, "name", Kind::Field, Property::Name)?,
                value: bounded_text(value, "value", Kind::Field, Property::Value)?,
            }),
            "page.rotate" | "page.delete" | "page.insert" | "page.duplicate" | "page.restore" => page_from(action, value),
            "page.template.spawn" => Ok(Self::SpawnTemplate {
                name: bounded_text(value, "name", Kind::Document, Property::Name)?,
                at: index(value, "at")?,
                rename: value.get("rename").and_then(Value::as_bool).unwrap_or(false),
            }),
            "page.template.hidden" => Ok(Self::SetTemplateHidden {
                name: bounded_text(value, "name", Kind::Document, Property::Name)?,
                hidden: value.get("hidden").and_then(Value::as_bool).ok_or(AdapterError::Missing("hidden"))?,
            }),
            "page.template.revise" => {
                Ok(Self::ReviseTemplate { name: bounded_text(value, "name", Kind::Document, Property::Name)?, copy: page_copy_field(value)? })
            }
            "page.replace" => replace_from(value),
            "page.move" => Ok(Self::MovePages { pages: pages_field(value)?, to: index(value, "to")? }),
            "page.reverse" => Ok(Self::ReversePages { pages: pages_field(value)? }),
            "page.insert_blank" => Ok(Self::InsertBlankPage {
                at: position(value)?,
                width: finite(required(value, "width")?, "width")?,
                height: finite(required(value, "height")?, "height")?,
            }),
            "page.box" => box_from(value),
            other => Err(AdapterError::Unsupported(format!("the change `{other}`"))),
        }
    }

    /// Write the change as its JSON body.
    pub fn to_value(&self) -> Value {
        match self {
            Self::AddAnnotation { name, page, mark, style, contents, author } => {
                let mut body = Map::new();
                body.insert("action".into(), json!(self.action()));
                body.insert("nm".into(), json!(name));
                body.insert("page".into(), json!(page));
                body.insert("shape".into(), mark_to_value(mark));
                let style = style_to_value(style);
                if !style.is_empty() {
                    body.insert("style".into(), Value::Object(style));
                }
                body.insert("contents".into(), json!(contents));
                body.insert("author".into(), json!(author));
                Value::Object(body)
            }
            Self::SetAnnotationContents { name, text } => json!({"action": self.action(), "nm": name, "text": text}),
            Self::Reply { name, parent, text, author, state } => {
                let mut body = json!({"action": self.action(), "nm": name, "parent": parent, "author": author});
                if let Some(state) = state {
                    body["state"] = json!(state_name(*state));
                } else {
                    body["text"] = json!(text.as_deref().unwrap_or_default());
                }
                body
            }
            Self::DeleteAnnotation { name } => json!({"action": self.action(), "nm": name}),
            Self::RestoreAnnotation { copy, body } => match (copy, body) {
                (Some(copy), _) => json!({"action": self.action(), "copy": copy}),
                (None, Some(body)) => json!({"action": self.action(), "body": body}),
                (None, None) => json!({"action": self.action()}),
            },
            Self::SetFieldValue { name, value } => json!({"action": self.action(), "name": name, "value": value}),
            Self::RotatePages { pages, degrees } => json!({"action": self.action(), "pages": pages, "degrees": degrees}),
            Self::DeletePages { pages } => json!({"action": self.action(), "pages": pages}),
            Self::InsertPage { at, copy } => json!({"action": self.action(), "at": at, "bytes": base64_encode(copy)}),
            Self::DuplicatePages { pages, at } => json!({"action": self.action(), "pages": pages, "at": at}),
            Self::RestorePage { at, copy, page_copy } => match page_copy {
                Some(bytes) => json!({"action": self.action(), "at": at, "bytes": base64_encode(bytes)}),
                None => json!({"action": self.action(), "at": at, "copy": copy}),
            },
            Self::SpawnTemplate { name, at, rename } => {
                json!({"action": self.action(), "name": name, "at": at, "rename": rename})
            }
            Self::SetTemplateHidden { name, hidden } => json!({"action": self.action(), "name": name, "hidden": hidden}),
            Self::ReviseTemplate { name, copy } => json!({"action": self.action(), "name": name, "bytes": base64_encode(copy)}),
            Self::ReplacePages { pages, name, bytes, src_pages } => {
                json!({"action": self.action(), "pages": pages, "name": name, "bytes": base64_encode(bytes), "src_pages": src_pages})
            }
            Self::MovePages { pages, to } => json!({"action": self.action(), "pages": pages, "to": to}),
            Self::ReversePages { pages } => json!({"action": self.action(), "pages": pages}),
            Self::InsertBlankPage { at, width, height } => {
                json!({"action": self.action(), "at": at, "width": width, "height": height})
            }
            Self::SetPageBox { pages, which, spec } => {
                json!({"action": self.action(), "pages": pages, "box": box_name(*which), "spec": box_spec_value(*spec)})
            }
        }
    }
}

// ── reading ───────────────────────────────────────────────────────────────────

fn add_from(value: &Value) -> Result<PdfChange, AdapterError> {
    let mark = match value.get("shape") {
        Some(shape) => mark_from(shape)?,
        // A v1 sticky note carried `at` without a `shape`, as the branch reads it.
        None => Mark::Note { at: number_array::<2>(value, "at")?, icon: NoteIcon::Comment },
    };
    Ok(PdfChange::AddAnnotation {
        name: bounded_text(value, "nm", Kind::Annotation, Property::Name)?,
        page: index(value, "page")?,
        mark,
        style: style_from(value.get("style"))?,
        contents: bounded_text(value, "contents", Kind::Annotation, Property::Contents)?,
        author: bounded_text(value, "author", Kind::Annotation, Property::Author)?,
    })
}

fn reply_from(value: &Value) -> Result<PdfChange, AdapterError> {
    let state = match value.get("state").and_then(Value::as_str) {
        Some(name) => Some(state_from(name)?),
        None => None,
    };
    let text = if state.is_some() { None } else { Some(bounded_text(value, "text", Kind::Annotation, Property::Contents)?) };
    Ok(PdfChange::Reply {
        name: bounded_text(value, "nm", Kind::Annotation, Property::Name)?,
        parent: bounded_text(value, "parent", Kind::Annotation, Property::Name)?,
        text,
        author: bounded_text(value, "author", Kind::Annotation, Property::Author)?,
        state,
    })
}

fn restore_from(value: &Value) -> Result<PdfChange, AdapterError> {
    let copy = value.get("copy").and_then(Value::as_str).map(str::to_owned);
    let body = value.get("body").cloned().filter(Value::is_object);
    if copy.is_none() && body.is_none() {
        return Err(AdapterError::Missing("copy or body"));
    }
    Ok(PdfChange::RestoreAnnotation { copy, body })
}

fn page_from(action: &str, value: &Value) -> Result<PdfChange, AdapterError> {
    Ok(match action {
        "page.rotate" => PdfChange::RotatePages {
            pages: pages_field(value)?,
            degrees: value.get("degrees").and_then(Value::as_i64).ok_or(AdapterError::Missing("degrees"))?,
        },
        "page.delete" => PdfChange::DeletePages { pages: pages_field(value)? },
        "page.insert" => PdfChange::InsertPage { at: index(value, "at")?, copy: page_copy_field(value)? },
        "page.duplicate" => {
            let at = value.get("at").filter(|at| !at.is_null()).map(|_| index(value, "at")).transpose()?;
            PdfChange::DuplicatePages { pages: pages_field(value)?, at }
        }
        _ => {
            let page_copy = value.get("bytes").map(|_| page_copy_field(value)).transpose()?;
            let copy = value.get("copy").and_then(Value::as_str).map(str::to_owned);
            if page_copy.is_none() && copy.is_none() {
                return Err(AdapterError::Missing("copy or bytes"));
            }
            PdfChange::RestorePage { at: index(value, "at")?, copy, page_copy }
        }
    })
}

/// A replace change: the pages it rewrites, the file it reads and that file's pages.
fn replace_from(value: &Value) -> Result<PdfChange, AdapterError> {
    let entries = required(value, "src_pages")?.as_array().ok_or(AdapterError::Type("src_pages"))?;
    if entries.is_empty() {
        return Err(AdapterError::Invalid("`src_pages` is empty".into()));
    }
    let mut src_pages = Vec::with_capacity(entries.len());
    for entry in entries {
        src_pages.push(entry.as_u64().and_then(|n| usize::try_from(n).ok()).ok_or(AdapterError::Type("src_pages"))?);
    }
    Ok(PdfChange::ReplacePages {
        pages: pages_field(value)?,
        name: bounded_text(value, "name", Kind::Document, Property::Name)?,
        bytes: page_copy_field(value)?,
        src_pages,
    })
}

/// The pages a structural change addresses: the increment 1.16 `pages` array, or the one page the
/// earlier wire named (`page` for a rotation or a delete, `source` for a duplicate).
fn pages_field(value: &Value) -> Result<Vec<usize>, AdapterError> {
    if let Some(entries) = value.get("pages") {
        let entries = entries.as_array().ok_or(AdapterError::Type("pages"))?;
        if entries.is_empty() {
            return Err(AdapterError::Invalid("`pages` is empty".into()));
        }
        let mut pages = Vec::with_capacity(entries.len());
        for entry in entries {
            pages.push(entry.as_u64().and_then(|n| usize::try_from(n).ok()).ok_or(AdapterError::Type("pages"))?);
        }
        return Ok(pages);
    }
    let single = value.get("page").or_else(|| value.get("source")).ok_or(AdapterError::Missing("pages"))?;
    single.as_u64().and_then(|n| usize::try_from(n).ok()).map(|page| vec![page]).ok_or(AdapterError::Type("pages"))
}

/// A structural change needs at least one page: an empty list is a body that means nothing.
fn named_pages(pages: &[usize]) -> Result<(), AdapterError> {
    if pages.is_empty() { Err(AdapterError::Invalid("the change names no page".into())) } else { Ok(()) }
}

/// The position an insert takes: the `at` of the increment 1.18 wire, or the page the earlier
/// wire addressed.
fn position(value: &Value) -> Result<usize, AdapterError> {
    if value.get("at").is_some() { index(value, "at") } else { index(value, "page") }
}

/// A page box change: the box by its name and the spec that sets, resets or insets it.
fn box_from(value: &Value) -> Result<PdfChange, AdapterError> {
    let name = value.get("box").or_else(|| value.get("which")).and_then(Value::as_str).ok_or(AdapterError::Missing("box"))?;
    let which = PageBox::from_name(name).ok_or_else(|| AdapterError::Unsupported(format!("the page box `{name}`")))?;
    let spec = required(value, "spec")?;
    let spec = if spec.get("remove").and_then(Value::as_bool) == Some(true) {
        BoxSpec::Remove
    } else if spec.get("rect").is_some() {
        BoxSpec::Rect(number_array::<4>(spec, "rect")?)
    } else if spec.get("margins").is_some() {
        BoxSpec::Margins(number_array::<4>(spec, "margins")?)
    } else {
        return Err(AdapterError::Missing("spec"));
    };
    Ok(PdfChange::SetPageBox { pages: pages_field(value)?, which, spec })
}

const fn box_name(which: PageBox) -> &'static str {
    match which {
        PageBox::Media => "media",
        PageBox::Crop => "crop",
        PageBox::Bleed => "bleed",
        PageBox::Trim => "trim",
        PageBox::Art => "art",
    }
}

fn box_spec_value(spec: BoxSpec) -> Value {
    match spec {
        BoxSpec::Remove => json!({"remove": true}),
        BoxSpec::Rect(rect) => json!({"rect": rect}),
        BoxSpec::Margins(margins) => json!({"margins": margins}),
    }
}

fn index(value: &Value, key: &'static str) -> Result<usize, AdapterError> {
    value.get(key).and_then(Value::as_u64).and_then(|n| usize::try_from(n).ok()).ok_or(AdapterError::Missing(key))
}

fn required<'a>(value: &'a Value, key: &'static str) -> Result<&'a Value, AdapterError> {
    value.get(key).ok_or(AdapterError::Missing(key))
}

fn string_field(value: &Value, key: &'static str) -> Result<String, AdapterError> {
    required(value, key)?.as_str().map(str::to_owned).ok_or(AdapterError::Type(key))
}

fn bounded_text(value: &Value, key: &'static str, kind: Kind, property: Property) -> Result<String, AdapterError> {
    let text = string_field(value, key)?;
    PdfSchema::check_bytes(kind, property, &text)?;
    Ok(text)
}

fn finite(value: &Value, what: &'static str) -> Result<f64, AdapterError> {
    value.as_f64().filter(|number| number.is_finite()).ok_or(AdapterError::Type(what))
}

fn number_array<const N: usize>(value: &Value, key: &'static str) -> Result<[f64; N], AdapterError> {
    let entries = required(value, key)?.as_array().ok_or(AdapterError::Type(key))?;
    if entries.len() != N {
        return Err(AdapterError::Invalid(format!("`{key}` needs {N} numbers")));
    }
    let mut out = [0.0; N];
    for (slot, entry) in out.iter_mut().zip(entries) {
        *slot = finite(entry, key)?;
    }
    Ok(out)
}

fn unit_field(value: &Value, key: &'static str) -> Result<f64, AdapterError> {
    let number = finite(value, key)?;
    if (0.0..=1.0).contains(&number) { Ok(number) } else { Err(AdapterError::Invalid(format!("`{key}` must be between 0 and 1"))) }
}

fn mark_from(shape: &Value) -> Result<Mark, AdapterError> {
    let kind = required(shape, "kind")?.as_str().ok_or(AdapterError::Type("kind"))?;
    match kind {
        "note" => {
            let at = number_array::<2>(shape, "at")?;
            let icon = match shape.get("icon").and_then(Value::as_str) {
                None => NoteIcon::Comment,
                Some(name) => icon_from(name).ok_or_else(|| AdapterError::Invalid(format!("unknown note icon `{name}`")))?,
            };
            Ok(Mark::Note { at, icon })
        }
        "text_markup" => {
            let name = required(shape, "markup")?.as_str().ok_or(AdapterError::Type("markup"))?;
            let markup = match name {
                "highlight" => Markup::Highlight,
                "underline" => Markup::Underline,
                "strike_out" => Markup::StrikeOut,
                "squiggly" => Markup::Squiggly,
                other => return Err(AdapterError::Unsupported(format!("the markup `{other}`"))),
            };
            Ok(Mark::TextMarkup { markup, quads: quads_from(shape)? })
        }
        "rectangle" => Ok(Mark::Rectangle { rect: number_array::<4>(shape, "rect")? }),
        "oval" => Ok(Mark::Oval { rect: number_array::<4>(shape, "rect")? }),
        "line" => Ok(Mark::Line {
            from: number_array::<2>(shape, "from")?,
            to: number_array::<2>(shape, "to")?,
            start: line_ending(shape, "start")?,
            end: line_ending(shape, "end")?,
        }),
        "ink" => Ok(Mark::Ink { strokes: strokes_from(shape)? }),
        "stamp" => {
            let name = required(shape, "stamp")?.as_str().ok_or(AdapterError::Type("stamp"))?;
            let stamp = StampKind::from_name(name.as_bytes()).ok_or_else(|| AdapterError::Unsupported(format!("the stamp `{name}`")))?;
            let by = match shape.get("by").filter(|by| !by.is_null()) {
                None => None,
                Some(_) => Some(bounded_text(shape, "by", Kind::Annotation, Property::StampText)?),
            };
            Ok(Mark::Stamp { rect: number_array::<4>(shape, "rect")?, stamp, by })
        }
        "text_box" => {
            let font_size = finite(required(shape, "font_size")?, "font_size")?;
            PdfSchema::check_font_size(font_size)?;
            Ok(Mark::TextBox { rect: number_array::<4>(shape, "rect")?, font_size })
        }
        other => Err(AdapterError::Unsupported(format!("the annotation shape `{other}`"))),
    }
}

/// A line ending by its `/LE` name (`None`, `OpenArrow`, …), as the engine writes it.
fn line_ending(shape: &Value, key: &'static str) -> Result<LineEnding, AdapterError> {
    let name = string_field(shape, key)?;
    LineEnding::parse(&name).ok_or_else(|| AdapterError::Invalid(format!("unknown line ending `{name}`")))
}

/// Freehand strokes: a bounded list of point lists, each point two finite numbers.
fn strokes_from(shape: &Value) -> Result<Vec<Vec<[f64; 2]>>, AdapterError> {
    let entries = required(shape, "strokes")?.as_array().ok_or(AdapterError::Type("strokes"))?;
    PdfSchema::check_count(Kind::Annotation, Property::Strokes, entries.len())?;
    let mut points = 0usize;
    let mut strokes = Vec::with_capacity(entries.len());
    for entry in entries {
        let points_in = entry.as_array().ok_or(AdapterError::Type("strokes"))?;
        points = points.saturating_add(points_in.len());
        let mut stroke = Vec::with_capacity(points_in.len());
        for pair in points_in {
            let numbers = pair.as_array().filter(|numbers| numbers.len() == 2).ok_or(AdapterError::Type("strokes"))?;
            stroke.push([finite(&numbers[0], "strokes")?, finite(&numbers[1], "strokes")?]);
        }
        strokes.push(stroke);
    }
    PdfSchema::check_count(Kind::Annotation, Property::Points, points)?;
    Ok(strokes)
}

fn quads_from(shape: &Value) -> Result<Vec<[f64; 8]>, AdapterError> {
    let entries = required(shape, "quads")?.as_array().ok_or(AdapterError::Type("quads"))?;
    PdfSchema::check_count(Kind::Annotation, Property::Quads, entries.len())?;
    let mut quads = Vec::with_capacity(entries.len());
    for entry in entries {
        let numbers = entry.as_array().filter(|numbers| numbers.len() == 8).ok_or(AdapterError::Type("quads"))?;
        let mut quad = [0.0; 8];
        for (slot, number) in quad.iter_mut().zip(numbers) {
            *slot = finite(number, "quads")?;
        }
        quads.push(quad);
    }
    Ok(quads)
}

fn style_from(style: Option<&Value>) -> Result<StyleOverride, AdapterError> {
    let Some(style) = style.filter(|style| !style.is_null()) else { return Ok(StyleOverride::default()) };
    let object = style.as_object().ok_or(AdapterError::Type("style"))?;
    for key in object.keys() {
        if !matches!(key.as_str(), "color" | "opacity" | "width" | "fill" | "border_color" | "border_shape") {
            return Err(AdapterError::Unsupported(format!("the style property `{key}`")));
        }
    }
    let color = color_field(object.get("color"), "color")?;
    let opacity = object.get("opacity").map(|value| unit_field(value, "opacity")).transpose()?;
    let width = match object.get("width") {
        None | Some(Value::Null) => None,
        Some(width) => {
            let width = finite(width, "width")?;
            if width < 0.0 {
                return Err(AdapterError::Invalid("`width` must not be negative".into()));
            }
            Some(width)
        }
    };
    let fill = color_field(object.get("fill"), "fill")?;
    let border_color = color_field(object.get("border_color"), "border_color")?;
    let border_shape = match object.get("border_shape") {
        None | Some(Value::Null) => None,
        Some(shape) => {
            let name = shape.as_str().ok_or(AdapterError::Type("border_shape"))?;
            Some(BorderShape::parse(name).ok_or_else(|| AdapterError::Invalid(format!("unknown border shape `{name}`")))?)
        }
    };
    Ok(StyleOverride { color, opacity, width, fill, border_color, border_shape })
}

/// An RGB colour, each channel 0–1; absent and `null` both leave the default.
fn color_field(color: Option<&Value>, key: &'static str) -> Result<Option<[f64; 3]>, AdapterError> {
    match color {
        None | Some(Value::Null) => Ok(None),
        Some(color) => {
            let entries = color.as_array().filter(|entries| entries.len() == 3).ok_or(AdapterError::Type(key))?;
            let mut rgb = [0.0; 3];
            for (slot, entry) in rgb.iter_mut().zip(entries) {
                *slot = unit_field(entry, key)?;
            }
            Ok(Some(rgb))
        }
    }
}

/// The branch's `IconWire` snake_case names.
fn icon_from(name: &str) -> Option<NoteIcon> {
    Some(match name {
        "comment" => NoteIcon::Comment,
        "note" => NoteIcon::Note,
        "help" => NoteIcon::Help,
        "insert" => NoteIcon::Insert,
        "key" => NoteIcon::Key,
        "new_paragraph" => NoteIcon::NewParagraph,
        "paragraph" => NoteIcon::Paragraph,
        "check" => NoteIcon::Check,
        "circle" => NoteIcon::Circle,
        "cross" => NoteIcon::Cross,
        "cross_hairs" => NoteIcon::CrossHairs,
        "star" => NoteIcon::Star,
        "right_arrow" => NoteIcon::RightArrow,
        "up_arrow" => NoteIcon::UpArrow,
        _ => return None,
    })
}

const fn state_name(state: ReviewState) -> &'static str {
    match state {
        ReviewState::None => "none",
        ReviewState::Accepted => "accepted",
        ReviewState::Rejected => "rejected",
        ReviewState::Cancelled => "cancelled",
        ReviewState::Completed => "completed",
    }
}

fn state_from(name: &str) -> Result<ReviewState, AdapterError> {
    Ok(match name {
        "none" => ReviewState::None,
        "accepted" => ReviewState::Accepted,
        "rejected" => ReviewState::Rejected,
        "cancelled" => ReviewState::Cancelled,
        "completed" => ReviewState::Completed,
        other => return Err(AdapterError::Unsupported(format!("the review state `{other}`"))),
    })
}

fn page_copy_field(value: &Value) -> Result<Vec<u8>, AdapterError> {
    let text = required(value, "bytes")?.as_str().ok_or(AdapterError::Type("bytes"))?;
    let bytes = base64_decode(text)?;
    PdfSchema::check_len(Kind::Page, Property::PageCopy, bytes.len())?;
    if !bytes.starts_with(b"%PDF-") {
        return Err(AdapterError::Invalid("a page copy must be a PDF file".into()));
    }
    Ok(bytes)
}

// ── writing ──────────────────────────────────────────────────────────────────

fn mark_to_value(mark: &Mark) -> Value {
    match mark {
        Mark::Note { at, icon } => json!({"kind": "note", "at": at, "icon": icon_name(*icon)}),
        Mark::TextMarkup { markup, quads } => json!({"kind": "text_markup", "markup": markup_name(*markup), "quads": quads}),
        Mark::Rectangle { rect } => json!({"kind": "rectangle", "rect": rect}),
        Mark::Oval { rect } => json!({"kind": "oval", "rect": rect}),
        Mark::Line { from, to, start, end } => json!({"kind": "line", "from": from, "to": to, "start": start.name(), "end": end.name()}),
        Mark::Ink { strokes } => json!({"kind": "ink", "strokes": strokes}),
        Mark::Stamp { rect, stamp, by } => {
            let mut shape = json!({"kind": "stamp", "rect": rect, "stamp": stamp.name()});
            if let Some(by) = by {
                shape["by"] = json!(by);
            }
            shape
        }
        Mark::TextBox { rect, font_size } => json!({"kind": "text_box", "rect": rect, "font_size": font_size}),
    }
}

fn style_to_value(style: &StyleOverride) -> Map<String, Value> {
    let mut object = Map::new();
    if let Some(color) = style.color {
        object.insert("color".into(), json!(color));
    }
    if let Some(opacity) = style.opacity {
        object.insert("opacity".into(), json!(opacity));
    }
    if let Some(width) = style.width {
        object.insert("width".into(), json!(width));
    }
    if let Some(fill) = style.fill {
        object.insert("fill".into(), json!(fill));
    }
    if let Some(border_color) = style.border_color {
        object.insert("border_color".into(), json!(border_color));
    }
    if let Some(border_shape) = style.border_shape {
        object.insert("border_shape".into(), json!(border_shape.name().to_ascii_lowercase()));
    }
    object
}

const fn markup_name(markup: Markup) -> &'static str {
    match markup {
        Markup::Highlight => "highlight",
        Markup::Underline => "underline",
        Markup::StrikeOut => "strike_out",
        Markup::Squiggly => "squiggly",
    }
}

const fn icon_name(icon: NoteIcon) -> &'static str {
    match icon {
        NoteIcon::Comment => "comment",
        NoteIcon::Note => "note",
        NoteIcon::Help => "help",
        NoteIcon::Insert => "insert",
        NoteIcon::Key => "key",
        NoteIcon::NewParagraph => "new_paragraph",
        NoteIcon::Paragraph => "paragraph",
        NoteIcon::Check => "check",
        NoteIcon::Circle => "circle",
        NoteIcon::Cross => "cross",
        NoteIcon::CrossHairs => "cross_hairs",
        NoteIcon::Star => "star",
        NoteIcon::RightArrow => "right_arrow",
        NoteIcon::UpArrow => "up_arrow",
    }
}

// ── base64 ───────────────────────────────────────────────────────────────────

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Base64 of a page copy, standard alphabet with padding (the branch's `encode_base64`).
pub fn base64_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        out.push(ALPHABET[(n >> 18) as usize & 63] as char);
        out.push(ALPHABET[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { ALPHABET[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { ALPHABET[n as usize & 63] as char } else { '=' });
    }
    out
}

/// Decode the branch's base64 body; a malformed body is refused, never repaired.
pub fn base64_decode(text: &str) -> Result<Vec<u8>, AdapterError> {
    let malformed = || AdapterError::Invalid("the page copy is not base64".into());
    let bytes = text.as_bytes();
    if !bytes.len().is_multiple_of(4) {
        return Err(malformed());
    }
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    for chunk in bytes.chunks(4) {
        let mut n = 0u32;
        let mut padding = 0usize;
        for (position, byte) in chunk.iter().enumerate() {
            if *byte == b'=' {
                if position < 2 {
                    return Err(malformed());
                }
                padding += 1;
                n <<= 6;
            } else {
                if padding > 0 {
                    return Err(malformed());
                }
                let value = ALPHABET.iter().position(|candidate| candidate == byte).ok_or_else(malformed)?;
                n = (n << 6) | value as u32;
            }
        }
        out.push((n >> 16) as u8);
        if padding < 2 {
            out.push((n >> 8) as u8);
        }
        if padding < 1 {
            out.push(n as u8);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn pdf_copy() -> Vec<u8> {
        b"%PDF-1.7\n".to_vec()
    }

    fn every_change() -> Vec<(PdfChange, &'static str, ChangeClass)> {
        use ChangeClass::{Merge, Structural};
        vec![
            (
                PdfChange::AddAnnotation {
                    name: "ada-1".into(),
                    page: 0,
                    mark: Mark::Note { at: [40.0, 250.0], icon: NoteIcon::Comment },
                    style: StyleOverride { color: Some([1.0, 0.82, 0.0]), opacity: Some(1.0), ..StyleOverride::default() },
                    contents: "hello".into(),
                    author: "ada".into(),
                },
                "annotation.add",
                Merge,
            ),
            (
                PdfChange::AddAnnotation {
                    name: "ada-line".into(),
                    page: 0,
                    mark: Mark::Line { from: [10.0, 10.0], to: [90.0, 90.0], start: LineEnding::None, end: LineEnding::OpenArrow },
                    style: StyleOverride { color: Some([0.89, 0.13, 0.13]), opacity: Some(1.0), width: Some(2.0), ..StyleOverride::default() },
                    contents: "an arrow".into(),
                    author: "ada".into(),
                },
                "annotation.add",
                Merge,
            ),
            (
                PdfChange::AddAnnotation {
                    name: "ada-ink".into(),
                    page: 0,
                    mark: Mark::Ink { strokes: vec![vec![[10.0, 10.0], [20.0, 30.0]], vec![[40.0, 40.0]]] },
                    style: StyleOverride::default(),
                    contents: "drawn".into(),
                    author: "ada".into(),
                },
                "annotation.add",
                Merge,
            ),
            (
                PdfChange::AddAnnotation {
                    name: "ada-stamp".into(),
                    page: 0,
                    mark: Mark::Stamp { rect: [20.0, 20.0, 120.0, 50.0], stamp: pdfcraft_engine::StampKind::Approved, by: Some("Ada".into()) },
                    style: StyleOverride::default(),
                    contents: "approved".into(),
                    author: "ada".into(),
                },
                "annotation.add",
                Merge,
            ),
            (
                PdfChange::AddAnnotation {
                    name: "ada-box".into(),
                    page: 0,
                    mark: Mark::TextBox { rect: [20.0, 200.0, 160.0, 240.0], font_size: 12.0 },
                    style: StyleOverride {
                        color: Some([0.0, 0.0, 0.0]),
                        opacity: Some(1.0),
                        width: Some(1.0),
                        fill: Some([1.0, 1.0, 0.8]),
                        border_color: Some([0.2, 0.3, 0.4]),
                        border_shape: Some(BorderShape::Oval),
                    },
                    contents: "a note in a box".into(),
                    author: "ada".into(),
                },
                "annotation.add",
                Merge,
            ),
            (PdfChange::SetAnnotationContents { name: "ada-1".into(), text: "hi".into() }, "annotation.set_contents", Merge),
            (
                PdfChange::Reply { name: "bo-1".into(), parent: "ada-1".into(), text: Some("agreed".into()), author: "bo".into(), state: None },
                "annotation.reply",
                Merge,
            ),
            (
                PdfChange::Reply {
                    name: "bo-status".into(),
                    parent: "ada-1".into(),
                    text: None,
                    author: "bo".into(),
                    state: Some(ReviewState::Accepted),
                },
                "annotation.reply",
                Merge,
            ),
            (PdfChange::DeleteAnnotation { name: "ada-1".into() }, "annotation.delete", Merge),
            (PdfChange::RestoreAnnotation { copy: Some("c1".into()), body: None }, "annotation.restore", Merge),
            (PdfChange::SetFieldValue { name: "name".into(), value: "Ada".into() }, "field.set_value", Merge),
            (PdfChange::RotatePages { pages: vec![0], degrees: 90 }, "page.rotate", Structural),
            (PdfChange::DeletePages { pages: vec![1] }, "page.delete", Structural),
            (PdfChange::InsertPage { at: 0, copy: pdf_copy() }, "page.insert", Structural),
            (PdfChange::DuplicatePages { pages: vec![0], at: Some(1) }, "page.duplicate", Structural),
            (PdfChange::RestorePage { at: 1, copy: None, page_copy: Some(pdf_copy()) }, "page.restore", Structural),
            (PdfChange::SpawnTemplate { name: "Blank".into(), at: 2, rename: true }, "page.template.spawn", Structural),
            (PdfChange::SetTemplateHidden { name: "Blank".into(), hidden: false }, "page.template.hidden", Structural),
            (PdfChange::ReviseTemplate { name: "Blank".into(), copy: pdf_copy() }, "page.template.revise", Structural),
            (
                PdfChange::ReplacePages { pages: vec![0, 2], name: "other.pdf".into(), bytes: pdf_copy(), src_pages: vec![0, 1] },
                "page.replace",
                Structural,
            ),
            (PdfChange::MovePages { pages: vec![0, 2], to: 3 }, "page.move", Structural),
            (PdfChange::ReversePages { pages: vec![0, 2] }, "page.reverse", Structural),
            (PdfChange::InsertBlankPage { at: 1, width: 300.0, height: 400.0 }, "page.insert_blank", Structural),
            (
                PdfChange::SetPageBox { pages: vec![0], which: PageBox::Crop, spec: BoxSpec::Margins([10.0, 20.0, 30.0, 40.0]) },
                "page.box",
                Structural,
            ),
            (PdfChange::SetPageBox { pages: vec![1], which: PageBox::Media, spec: BoxSpec::Rect([0.0, 0.0, 612.0, 792.0]) }, "page.box", Structural),
            (PdfChange::SetPageBox { pages: vec![2], which: PageBox::Trim, spec: BoxSpec::Remove }, "page.box", Structural),
        ]
    }

    #[test]
    fn the_wire_names_are_stable_and_a_body_round_trips() {
        for (change, name, class) in every_change() {
            assert_eq!(change.action(), name);
            assert_eq!(change.class(), class);
            let body = change.to_value();
            assert_eq!(body["action"], name);
            let read = PdfChange::from_value(&body).expect("the body reads back");
            assert_eq!(read, change, "{name} did not round-trip");
        }
    }

    #[test]
    fn a_change_outside_the_projection_is_refused_by_name() {
        let text = json!({"action": "page.text.set", "page": 0, "text": "x"});
        assert!(matches!(PdfChange::from_value(&text), Err(AdapterError::Unsupported(action)) if action.contains("page.text.set")));
        // A text box crosses the wire in increment 1.17, but its Fill & Sign sibling, a custom
        // stamp (its picture is an object reference no replica holds) and a part opacity do not.
        let typewriter = json!({
            "action": "annotation.add", "nm": "s-1", "page": 0,
            "shape": {"kind": "typewriter", "rect": [0, 0, 10, 10], "font_size": 12}, "contents": "", "author": "ada"
        });
        assert!(matches!(PdfChange::from_value(&typewriter), Err(AdapterError::Unsupported(_))));
        let style = json!({
            "action": "annotation.add", "nm": "s-1", "page": 0,
            "shape": {"kind": "note", "at": [1, 2]}, "style": {"fill_opacity": 0.5},
            "contents": "", "author": "ada"
        });
        assert!(matches!(PdfChange::from_value(&style), Err(AdapterError::Unsupported(_))));
        // A text box whose font size is outside the model's range fails like a wire body would.
        let over_bound = json!({
            "action": "annotation.add", "nm": "s-2", "page": 0,
            "shape": {"kind": "text_box", "rect": [0, 0, 10, 10], "font_size": 5000}, "contents": "", "author": "ada"
        });
        assert!(matches!(PdfChange::from_value(&over_bound), Err(AdapterError::Invalid(_))));
    }

    #[test]
    fn a_page_tree_change_outside_its_bounds_is_refused_before_the_wire() {
        // A structural change with no page means nothing.
        assert!(matches!(PdfChange::MovePages { pages: vec![], to: 0 }.check(), Err(AdapterError::Invalid(_))));
        assert!(matches!(
            PdfChange::SetPageBox { pages: vec![], which: PageBox::Crop, spec: BoxSpec::Remove }.check(),
            Err(AdapterError::Invalid(_))
        ));
        // Reversing fewer than two pages would change nothing.
        assert!(matches!(PdfChange::ReversePages { pages: vec![1, 1] }.check(), Err(AdapterError::Invalid(_))));
        PdfChange::ReversePages { pages: vec![0, 1] }.check().expect("two pages reverse");
        // A blank page is bounded by Annex C.
        PdfChange::InsertBlankPage { at: 0, width: crate::schema::MAX_PAGE_PT, height: 300.0 }.check().expect("the limit passes");
        assert!(matches!(PdfChange::InsertBlankPage { at: 0, width: 0.0, height: 300.0 }.check(), Err(AdapterError::Invalid(_))));
        assert!(matches!(PdfChange::InsertBlankPage { at: 0, width: 1.0, height: 20_000.0 }.check(), Err(AdapterError::Invalid(_))));
        // A box needs a real rectangle or non-negative margins, and the media box cannot be removed.
        assert!(matches!(
            PdfChange::SetPageBox { pages: vec![0], which: PageBox::Crop, spec: BoxSpec::Rect([0.0, 0.0, 0.5, 10.0]) }.check(),
            Err(AdapterError::Invalid(_))
        ));
        assert!(matches!(
            PdfChange::SetPageBox { pages: vec![0], which: PageBox::Crop, spec: BoxSpec::Margins([-1.0, 0.0, 0.0, 0.0]) }.check(),
            Err(AdapterError::Invalid(_))
        ));
        assert!(matches!(
            PdfChange::SetPageBox { pages: vec![0], which: PageBox::Media, spec: BoxSpec::Remove }.check(),
            Err(AdapterError::Invalid(_))
        ));
        // A body read from the wire is refused by the same gate.
        let bad = json!({"action": "page.insert_blank", "at": 0, "width": -1, "height": 300});
        let change = PdfChange::from_value(&bad).expect("the body reads, its bounds are the change's");
        assert!(change.check().is_err());
    }

    #[test]
    fn base64_round_trips_and_a_malformed_copy_is_refused() {
        for data in [b"".as_slice(), b"a", b"ab", b"abc", b"\x00\xff\x10page"] {
            let encoded = base64_encode(data);
            assert_eq!(base64_decode(&encoded).expect("our own base64 decodes"), data);
        }
        assert_eq!(base64_encode(b"abc"), "YWJj");
        assert_eq!(base64_decode("YWJj").expect("a known body"), b"abc");
        assert!(base64_decode("YWJ").is_err(), "a length that is not a multiple of four is refused");
        assert!(base64_decode("Y=Jj").is_err(), "padding in the middle is refused");
        let bad = json!({"action": "page.insert", "at": 0, "bytes": "***"});
        assert!(PdfChange::from_value(&bad).is_err());
    }
}
