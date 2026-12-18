//! Custom stamps (Add a stamp ▸ Custom stamps ▸ Create): a PDF page or an image saved in the
//! user's stamp library under a category and a name, then placed like any stamp. Also the Stamp
//! tool itself, which places a built-in or a custom stamp with one click.

use std::borrow::Cow;
use std::sync::Arc;

use craft::behavior::{CancelReason, Cursor, CursorIcon, DisplayOrder, DropOperation, ItemSource, Selection, SelectionChange};
use craft::host::{PickRequest, Picked};
use craft::ui::canvas::{CanvasTool, ToolAction, ToolContext, ToolPath, ToolPointer};
use craft::ui::contract::{Bind, CollectionEvent, Entry, Props as _, SelectMode, Show as _, ShowCollection as _, ShowContainer as _};
use craft::ui::contract::{DropMark, DropTarget, DropZone, ListDrag};
use craft::ui::dialog::DialogId;
use craft::ui::list::{List, ListRow};
use craft::ui::menu::Menu;
use craft::ui::patterns::form_dialogs::{DialogFields, HostedParamDialog, NumberUnit, Param, ParamDialog, ParamKind};
use craft::ui::pickers::ComboBox;
use craft::ui::primitives::Draw;
use craft::ui::runtime::drag;
use craft::ui::sections::Section;
use craft::ui::text::TextField;
use egui::Pos2;
use pdfcraft_engine::{Edit, MarkFile, NewAnnotation, Shape, StampGroup, StampKind, Style};
use serde::{Deserialize, Serialize};

use crate::comments::PageMap;

use crate::units::Unit;
use crate::{PdfCraftApp, QuickTool};

/// Stamp files larger than this aren't kept in the library (it lives in the app's settings).
pub const MAX_STAMP_BYTES: usize = 4 << 20;

fn source_problem_notice(problem: &pdfcraft_engine::SourceProblem) -> String {
    match problem {
        pdfcraft_engine::SourceProblem::Password | pdfcraft_engine::SourceProblem::WrongPassword => tl!("Password-protected").to_string(),
        pdfcraft_engine::SourceProblem::NotPermitted => tl!("Its security settings don't allow copying pages").to_string(),
        pdfcraft_engine::SourceProblem::Unreadable(reason) => crate::i18n::fmt(tl!("Can't be read: {e}"), &[("e", reason)]),
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CustomStamp {
    pub category: String,
    pub name: String,
    /// The source file's name (its extension tells images from PDFs).
    pub file: String,
    /// The page of a PDF (0-based).
    #[serde(default)]
    pub page: usize,
    #[serde(with = "b64")]
    pub data: Arc<Vec<u8>>,
    /// A line under the picture, filled in when the stamp is placed (#1741): `{name}`,
    /// `{date}` and `{time}` become the author and now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<String>,
    /// The size it is placed at, in points as the page is shown (width, height): the stamp keeps its shape and
    /// fits inside, centred where it is placed. `None` places it at its natural size.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<[f64; 2]>,
}

/// The smallest and largest side of a stamp's saved size, in points (the automation tool's limits).
pub const STAMP_SIDES: std::ops::RangeInclusive<f64> = 1.0..=14_400.0;

impl CustomStamp {
    /// The saved size, when both sides are within [`STAMP_SIDES`].
    pub fn placed_size(&self) -> Option<[f64; 2]> {
        self.size.filter(|s| s.iter().all(|v| STAMP_SIDES.contains(v)))
    }
}

/// What a drag of a custom stamp from the palette carries to the page: the stamp and its line, filled in when the
/// drag started.
#[derive(Clone, Debug)]
pub(crate) struct StampDrag {
    pub stamp: CustomStamp,
    pub line: Option<String>,
}

/// The line a new dynamic custom stamp offers: what the built-in dynamic stamps write.
pub const DEFAULT_LINE: &str = "By {name} at {time}, {date}";

/// The key of the Create Custom Stamp dialog, which names it to the dialog host.
const DIALOG_KEY: &str = "comment.stamp";
/// The dialog's field keys.
const CATEGORY: &str = "category";
const NAME: &str = "name";
const DYNAMIC: &str = "dynamic";
const LINE: &str = "line";

mod b64 {
    use std::sync::Arc;

    use base64::Engine as _;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(v: &Arc<Vec<u8>>, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&base64::engine::general_purpose::STANDARD.encode(v.as_slice()))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Arc<Vec<u8>>, D::Error> {
        let s = String::deserialize(d)?;
        base64::engine::general_purpose::STANDARD.decode(s).map(Arc::new).map_err(serde::de::Error::custom)
    }
}

/// Which stamp the Stamp tool places.
#[derive(Clone, Debug)]
pub enum StampChoice {
    /// One of the built-in stamps.
    Builtin(StampKind),
    /// A stamp from the user's library.
    Custom(CustomStamp),
}

/// A press the tool owns: the page it landed on, where, and the same point in that page's user space. The page
/// tool is built each pass, so the session keeps it from the press to its release.
pub(crate) struct StampPress {
    page: usize,
    pos: Pos2,
    user: [f64; 2],
}

/// The Stamp tool: a click on a page places the chosen stamp centred on it, upright as the page is shown. The
/// canvas takes the edit with [`StampTool::placed`] and goes back to selecting.
pub struct StampTool<'a> {
    choice: StampChoice,
    by_line: String,
    line: Option<String>,
    author: String,
    map: &'a PageMap<'a>,
    press: &'a mut Option<StampPress>,
    placed: Option<Edit>,
}

impl<'a> StampTool<'a> {
    /// A tool placing `choice`. `by_line` is the built-in dynamic stamps' line, `line` a custom stamp's own, both
    /// already filled in for now; `map` holds the pages on screen and the document's page geometry, which lays out a
    /// built-in stamp in view space, and takes a pointer to the page's user space, whatever the view's rotation.
    /// `press` is the session's slot for the tool's press.
    pub(crate) fn new(
        choice: StampChoice,
        by_line: String,
        line: Option<String>,
        author: String,
        map: &'a PageMap<'a>,
        press: &'a mut Option<StampPress>,
    ) -> Self {
        Self { choice, by_line, line, author, map, press, placed: None }
    }

    /// The edit a click placed, once; the canvas applies it.
    pub fn placed(&mut self) -> Option<Edit> {
        self.placed.take()
    }

    /// The edit that places the stamp at `user` on `page`.
    fn edit_at(&self, page: usize, user: [f64; 2]) -> Option<Edit> {
        match &self.choice {
            StampChoice::Builtin(kind) => {
                let (w, h) = kind.size();
                let rect = shown_box(self.map, page, user, [w, h])?;
                let by = (kind.group() == StampGroup::Dynamic).then(|| self.by_line.clone());
                let shape = Shape::Stamp { rect, stamp: *kind, by };
                Some(Edit::AddAnnotation(NewAnnotation {
                    page,
                    style: Style::default_for(&shape),
                    shape,
                    contents: String::new(),
                    author: self.author.clone(),
                }))
            }
            StampChoice::Custom(stamp) => custom_stamp_edit(stamp, self.line.clone(), &self.author, self.map, page, user),
        }
    }
}

/// The box of `size` (width, height as the page is shown) centred at `user` on `page`, in its user space: laid out in
/// view space, so what it holds is upright as the page is shown.
fn shown_box(map: &PageMap<'_>, page: usize, user: [f64; 2], [w, h]: [f64; 2]) -> Option<[f64; 4]> {
    let info = map.info.pages.get(page)?;
    let [vx, vy] = info.user_to_view(user[0] as f32, user[1] as f32);
    let a = info.view_to_user((f64::from(vx) - w / 2.0) as f32, (f64::from(vy) - h / 2.0) as f32);
    let b = info.view_to_user((f64::from(vx) + w / 2.0) as f32, (f64::from(vy) + h / 2.0) as f32);
    Some([f64::from(a[0].min(b[0])), f64::from(a[1].min(b[1])), f64::from(a[0].max(b[0])), f64::from(a[1].max(b[1]))])
}

/// The edit placing a custom stamp centred at `user` on `page`, with its `line` already filled in: fitted inside its
/// saved size, keeping its shape, or at its natural size without one. A click and a drop from the palette both place
/// it this way.
pub(crate) fn custom_stamp_edit(
    stamp: &CustomStamp,
    line: Option<String>,
    author: &str,
    map: &PageMap<'_>,
    page: usize,
    user: [f64; 2],
) -> Option<Edit> {
    let rect = match stamp.placed_size() {
        Some(size) => shown_box(map, page, user, size)?,
        None => [user[0], user[1], user[0], user[1]],
    };
    Some(Edit::AddCustomStamp {
        page,
        rect,
        name: stamp.name.clone(),
        file: MarkFile { name: stamp.file.clone(), bytes: stamp.data.clone(), page: stamp.page },
        author: author.to_owned(),
        line,
    })
}

impl CanvasTool for StampTool<'_> {
    fn press(&mut self, pointer: &ToolPointer, _cx: &mut ToolContext<'_>) -> ToolAction {
        let Some(placed) = self.map.pages.iter().find(|p| p.rect.contains(pointer.pos)) else { return ToolAction::Ignored };
        let at = self.map.view.to_doc(pointer.pos);
        let user = self.map.to_user(placed.page, at);
        *self.press = Some(StampPress { page: placed.page, pos: pointer.pos, user });
        ToolAction::Claimed
    }

    fn drag(&mut self, _pointer: &ToolPointer, _cx: &mut ToolContext<'_>) {}

    /// A release within the click distance of the press places the stamp; a drag past it places nothing.
    fn release(&mut self, pointer: &ToolPointer, cx: &mut ToolContext<'_>) {
        let Some(press) = self.press.take() else { return };
        if (pointer.pos - press.pos).length() <= cx.slop {
            self.placed = self.edit_at(press.page, press.user);
        }
    }

    fn cancel(&mut self, _reason: CancelReason, _cx: &mut ToolContext<'_>) {
        *self.press = None;
    }

    fn paint(&self, _draw: &Draw<'_>, _cx: &ToolContext<'_>) {}

    fn cursor(&self, _cx: &ToolContext<'_>) -> Cursor {
        Cursor::System(CursorIcon::Crosshair)
    }

    fn command_form(&self) -> ToolPath {
        ToolPath::Command("the Add a stamp command")
    }
}

/// The Create (or Edit) Custom Stamp dialog the app keeps while it is open: the dialog's id and the file it makes a
/// stamp of. The category, name, line and size live in the dialog's own fields.
pub struct CreateStampDialog {
    /// The hosted dialog's id.
    pub id: DialogId,
    /// The chosen file's name.
    pub file: String,
    /// The chosen file's bytes.
    pub data: Arc<Vec<u8>>,
    /// The library stamp the dialog edits; `None` creates one.
    pub editing: Option<usize>,
}

/// The size rows' keys: whether the stamp has a saved size, the unit its sides are shown in, and the sides in points.
const SIZED: &str = "sized";
const UNIT: &str = "unit";
const WIDTH: &str = "width";
const HEIGHT: &str = "height";

/// The id of a unit in the dialog's unit choice.
fn unit_id(unit: Unit) -> &'static str {
    unit.label()
}

/// The size rows: a saved size, its unit and its sides (in points, shown in the chosen unit).
fn size_params() -> Vec<Param> {
    let units: Vec<NumberUnit> =
        Unit::ALL.iter().map(|u| NumberUnit::new(unit_id(*u), crate::dialogs::unit_kind(*u), u.label(), 1.0 / u.per_point())).collect();
    let choices = Unit::ALL.iter().map(|u| (unit_id(*u).to_string(), u.label().into())).collect();
    let side = |key: &'static str, label: &'static str| {
        Param::number_in_units(key, label, 72.0, 1.0, 2, UNIT, units.clone())
            .bounds(Some(*STAMP_SIDES.start()), Some(*STAMP_SIDES.end()))
            .visible_when(SIZED, true)
    };
    vec![
        Param::new(SIZED, tl!("Place at a saved size"), ParamKind::bool(false)),
        Param::new(UNIT, tl!("Units"), ParamKind::choice(choices, Some(unit_id(Unit::Millimetres).to_string()))).visible_when(SIZED, true),
        side(WIDTH, tl!("Width")),
        side(HEIGHT, tl!("Height")),
        Param::read_only_text("size hint", "", tl!("The stamp keeps its shape and fits inside this size, wherever it is placed."))
            .full_width()
            .visible_when(SIZED, true),
    ]
}

/// The size the dialog's fields ask for, if any.
fn size_of(fields: &DialogFields) -> Option<[f64; 2]> {
    if !fields.bool(SIZED).unwrap_or(false) {
        return None;
    }
    Some([fields.number(WIDTH)?, fields.number(HEIGHT)?]).filter(|s| s.iter().all(|v| STAMP_SIDES.contains(v)))
}

/// The categories of the library, sorted and without repeats.
fn categories(stamps: &[CustomStamp]) -> Vec<String> {
    let mut c: Vec<String> = stamps.iter().map(|s| s.category.clone()).collect();
    c.sort();
    c.dedup();
    c
}

/// The dialog's rows over `file` and the existing `categories`. Editing a library stamp (`edited`: its category and
/// name) shows them without changing them, and changes its line and size.
fn create_params(file: &str, categories: &[String], edited: Option<&(String, String)>) -> Vec<Param> {
    let categories = categories.to_vec();
    let from = Param::read_only_text("file", "", crate::i18n::fmt(tl!("From {file}"), &[("file", file)])).full_width();
    let names = match edited {
        Some((category, name)) => vec![
            Param::read_only_text("shown category", tl!("Category"), category.clone()),
            Param::read_only_text("shown name", tl!("Name"), name.clone()),
        ],
        None => vec![
            Param::custom(CATEGORY, tl!("Category"), move |ui, fields, _| {
                let entries: Vec<Entry<String>> = categories.iter().map(|c| Entry::new(c.clone(), c.clone())).collect();
                let mut value = fields.text(CATEGORY).unwrap_or_default().to_owned();
                let shown = ComboBox::new(tl!("Category"), Bind::bound(&mut value), &entries).placeholder(tl!("My stamps")).show(ui);
                fields.set(CATEGORY, value);
                shown.edit.response
            }),
            Param::new(NAME, tl!("Name"), ParamKind::text("")),
        ],
    };
    std::iter::once(from)
        .chain(names)
        .chain([
            // A dynamic stamp (#1741): a line under the picture, filled in when it is placed.
            Param::new(DYNAMIC, tl!("Add a line filled in when the stamp is placed"), ParamKind::bool(false)),
            Param::custom(LINE, tl!("Line"), |ui, fields, _| {
                let mut value = fields.text(LINE).unwrap_or_default().to_owned();
                let shown = TextField::new(tl!("Line"), Bind::bound(&mut value)).limit(pdfcraft_engine::MAX_STAMP_LINE).show(ui);
                fields.set(LINE, value);
                shown.response
            })
            .visible_when(DYNAMIC, true),
            Param::read_only_text("hint", "", tl!("{name}, {date} and {time} become your name, the date and the time."))
                .full_width()
                .visible_when(DYNAMIC, true),
        ])
        .chain(size_params())
        .collect()
}

/// Whether the dialog's values make a stamp: a category and a name, a line when one is asked for, and sides within
/// the limits when a saved size is.
fn fields_ok(fields: &DialogFields) -> bool {
    let filled = |key: &str| fields.text(key).is_some_and(|t| !t.trim().is_empty());
    filled(CATEGORY)
        && filled(NAME)
        && (!fields.bool(DYNAMIC).unwrap_or(false) || filled(LINE))
        && (!fields.bool(SIZED).unwrap_or(false) || size_of(fields).is_some())
}

/// The size a new stamp of an image offers: the physical size its file records (dots per inch), when that is a
/// plausible print resolution, else the natural size it would be placed at (at most 200 pt). `None` for a PDF page.
fn offered_size(data: &[u8]) -> Option<[f64; 2]> {
    let (w, h) = pdfcraft_engine::image_dimensions(data)?;
    let (w, h) = (f64::from(w), f64::from(h));
    if let Some(dpi) = image_dpi(data).filter(|d| (100.0..=2400.0).contains(d)) {
        let size = [w * 72.0 / dpi, h * 72.0 / dpi];
        if size.iter().all(|v| STAMP_SIDES.contains(v)) {
            return Some(size);
        }
    }
    let k = (200.0 / w.max(h)).min(1.0);
    Some([w * k, h * k]).filter(|s| s.iter().all(|v| STAMP_SIDES.contains(v)))
}

/// The horizontal resolution a PNG (`pHYs` in metres) or a JPEG (JFIF density) records, in dots per inch.
fn image_dpi(data: &[u8]) -> Option<f64> {
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        let mut at = 8;
        while let Some(head) = data.get(at..at + 8) {
            let len = u32::from_be_bytes(head[..4].try_into().ok()?) as usize;
            let body = data.get(at + 8..at + 8 + len)?;
            match &head[4..] {
                b"pHYs" if len == 9 && body[8] == 1 => {
                    let per_metre = u32::from_be_bytes(body[..4].try_into().ok()?);
                    return Some(f64::from(per_metre) * 0.0254);
                }
                b"IDAT" | b"IEND" => return None,
                _ => at += 12 + len,
            }
        }
        None
    } else if data.starts_with(&[0xFF, 0xD8]) && data.get(6..11) == Some(b"JFIF\0") {
        let units = *data.get(13)?;
        let x = f64::from(u16::from_be_bytes([*data.get(14)?, *data.get(15)?]));
        match units {
            1 => Some(x),
            2 => Some(x * 2.54),
            _ => None,
        }
    } else {
        None
    }
}

/// A row of the palette's list: a category heading or a stamp.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum PaletteKey {
    /// The category at this position of the sorted categories.
    Heading(usize),
    /// The stamp at this index of the library.
    Stamp(usize),
}

/// The palette's rows: each category's heading followed by its stamps.
struct PaletteRows {
    rows: Vec<(PaletteKey, String)>,
}

impl PaletteRows {
    fn of(stamps: &[CustomStamp]) -> Self {
        let mut rows = Vec::new();
        for (c, category) in categories(stamps).into_iter().enumerate() {
            rows.push((PaletteKey::Heading(c), category.clone()));
            rows.extend(stamps.iter().enumerate().filter(|(_, s)| s.category == category).map(|(i, s)| (PaletteKey::Stamp(i), s.name.clone())));
        }
        Self { rows }
    }
}

impl DisplayOrder<PaletteKey> for PaletteRows {
    fn len(&self) -> usize {
        self.rows.len()
    }

    fn key(&self, at: usize) -> PaletteKey {
        self.rows.get(at).map_or(PaletteKey::Heading(usize::MAX), |(key, _)| *key)
    }

    fn is_section(&self, at: usize) -> bool {
        matches!(self.rows.get(at), Some((PaletteKey::Heading(_), _)))
    }

    fn text(&self, at: usize) -> Option<Cow<'_, str>> {
        self.rows.get(at).map(|(_, name)| Cow::Borrowed(name.as_str()))
    }
}

impl ItemSource<PaletteKey> for PaletteRows {}

/// The Custom stamps section of the stamps palette.
pub(crate) fn palette_section(app: &mut PdfCraftApp, ui: &mut egui::Ui) {
    let rows = PaletteRows::of(&app.custom_stamps);
    let mut selection = match app.quick_tool {
        QuickTool::CustomStamp(i) => Selection::single(PaletteKey::Stamp(i)),
        _ => Selection::default(),
    };
    let (mut choose, mut remove, mut act) = (None, None, None);
    let selected_size = app.selected_stamp_size().is_some();
    // A stamp dragged onto a page is placed there; its line is filled in for when the drag starts.
    let author = app.comment_prefs.author.clone();
    let drags: Arc<Vec<StampDrag>> = Arc::new(
        app.custom_stamps
            .iter()
            .map(|stamp| StampDrag {
                stamp: stamp.clone(),
                line: stamp.line.as_deref().filter(|l| !l.trim().is_empty()).map(|l| app.session.stamp_line(l, &author)),
            })
            .collect(),
    );
    Section::fixed(tl!("Custom")).id_salt("custom-stamps").show(ui, |ui, _| {
        let drags = drags.clone();
        let out = List::new(tl!("Custom stamps"))
            .natural_height(true)
            .select(SelectMode::Single)
            .selection(Bind::bound(&mut selection))
            .drag_payload(move |drag: &ListDrag<PaletteKey>| match drag.grabbed {
                PaletteKey::Stamp(i) => drags.get(i).cloned(),
                PaletteKey::Heading(_) => None,
            })
            .show_items(ui, &rows, &mut |key, item| match key {
                PaletteKey::Heading(_) => ListRow::new(rows.text(item.at).unwrap_or_default().into_owned()).section_heading().state(item.row.clone()),
                PaletteKey::Stamp(_) => ListRow::new(rows.text(item.at).unwrap_or_default().into_owned()).state(item.row.clone()),
            });
        for event in out.events {
            match event {
                CollectionEvent::Selection { change: SelectionChange::Set(keys), .. } => {
                    if let Some(PaletteKey::Stamp(i)) = keys.last() {
                        choose = Some(*i);
                    }
                }
                CollectionEvent::Selection { change: SelectionChange::Toggle(PaletteKey::Stamp(i)), .. }
                | CollectionEvent::Activate(PaletteKey::Stamp(i)) => choose = Some(i),
                _ => {}
            }
        }
        let stamp = out.menu.as_ref().and_then(|m| match m.key {
            PaletteKey::Stamp(i) => Some(i),
            PaletteKey::Heading(_) => None,
        });
        if let Some(i) = stamp {
            let entries = [
                Entry::new(StampAction::Edit, tl!("Edit stamp…")),
                Entry::new(StampAction::UseSelectedSize, tl!("Use the selected stamp's size")).enabled(selected_size),
                Entry::new(StampAction::NaturalSize, tl!("Place at natural size"))
                    .enabled(app.custom_stamps.get(i).is_some_and(|s| s.placed_size().is_some())),
                Entry::new(StampAction::Delete, tl!("Delete stamp")),
            ];
            if let Some(action) = Menu::context(tl!("Custom stamp"), &out.response).pick(ui, &entries).picked {
                act = Some((i, action));
            }
        }
    });
    if let Some(i) = choose {
        app.quick_tool = QuickTool::CustomStamp(i);
    }
    match act {
        Some((i, StampAction::Edit)) => app.start_edit_stamp(&ui.ctx().clone(), i),
        Some((i, StampAction::UseSelectedSize)) => app.use_selected_size(i),
        Some((i, StampAction::NaturalSize)) => {
            if let Some(stamp) = app.custom_stamps.get_mut(i) {
                stamp.size = None;
            }
        }
        Some((i, StampAction::Delete)) => remove = Some(i),
        None => {}
    }
    if let Some(i) = remove.filter(|i| *i < app.custom_stamps.len()) {
        app.custom_stamps.remove(i);
        app.quick_tool = QuickTool::Select;
    }
    if craft::ui::buttons::Button::new(tl!("Create custom stamp…")).tooltip(tl!("From a PDF page or an image")).show(ui).clicked() {
        app.pick_stamp_file();
    }
}

impl PdfCraftApp {
    /// Create ▸ choose a PDF or an image for a new custom stamp.
    pub(crate) fn pick_stamp_file(&mut self) {
        let request = PickRequest::open("stamp")
            .title(tl!("Select a file for the stamp"))
            .filter(tl!("PDF or image"), &["pdf", "png", "jpg", "jpeg", "tif", "tiff", "gif", "bmp", "jp2", "j2k", "jpx"]);
        self.pick_file(request, None, move |app, ctx, picked| match picked {
            Picked::Paths(paths) => {
                let Some(path) = paths.into_iter().next() else { return };
                match std::fs::read(&path) {
                    Ok(bytes) => {
                        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        app.start_custom_stamp(ctx, name, bytes);
                    }
                    Err(e) => app.notify_fmt("Couldn't read {name}: {e}", &[("name", &path.display().to_string()), ("e", &e.to_string())]),
                }
            }
            Picked::Contents(files) => {
                if let Some((name, bytes)) = files.into_iter().next() {
                    app.start_custom_stamp(ctx, name, bytes);
                }
            }
            _ => {}
        });
    }

    /// Open the Create Custom Stamp dialog for a file.
    pub fn start_custom_stamp(&mut self, ctx: &egui::Context, file: String, bytes: Vec<u8>) {
        if bytes.len() > MAX_STAMP_BYTES {
            self.notify_fmt("{file} is too large for a stamp (at most {n} MB)", &[("file", &file), ("n", &(MAX_STAMP_BYTES >> 20).to_string())]);
            return;
        }
        let bytes = Arc::new(bytes);
        if let Err(reason) = pdfcraft_engine::mark_source_check(&bytes) {
            let reason = source_problem_notice(&reason);
            self.notify_fmt("Couldn't use {file}: {reason}", &[("file", &file), ("reason", &reason)]);
            return;
        }

        let name = file.rsplit_once('.').map_or(file.as_str(), |(s, _)| s).to_string();
        let category = self.custom_stamps.last().map(|s| s.category.clone()).unwrap_or_else(|| tl!("My stamps").into());
        let mut fields = DialogFields::from_pairs([(CATEGORY, category), (NAME, name), (LINE, DEFAULT_LINE.to_owned())]);
        // A scan that records its resolution offers its printed size; the stamp keeps its natural size unless asked.
        let offered = offered_size(&bytes);
        set_size_fields(&mut fields, false, offered, self.units);
        self.open_stamp_dialog(ctx, fields, file, bytes, None);
    }

    /// Edit ▸ the Create dialog over library stamp `i`, with its values: OK changes its line and saved size.
    pub(crate) fn start_edit_stamp(&mut self, ctx: &egui::Context, i: usize) {
        let Some(stamp) = self.custom_stamps.get(i).cloned() else { return };
        let mut fields = DialogFields::from_pairs([
            (CATEGORY, stamp.category.clone()),
            (NAME, stamp.name.clone()),
            (LINE, stamp.line.clone().unwrap_or_else(|| DEFAULT_LINE.to_owned())),
        ]);
        fields.set(DYNAMIC, stamp.line.is_some());
        let size = stamp.placed_size().or_else(|| self.selected_stamp_size()).or_else(|| offered_size(&stamp.data));
        set_size_fields(&mut fields, stamp.placed_size().is_some(), size, self.units);
        self.open_stamp_dialog(ctx, fields, stamp.file, stamp.data, Some(i));
    }

    fn open_stamp_dialog(&mut self, ctx: &egui::Context, fields: DialogFields, file: String, data: Arc<Vec<u8>>, editing: Option<usize>) {
        let existing = categories(&self.custom_stamps);
        let shown_file = file.clone();
        let title = if editing.is_some() { tl!("Edit Custom Stamp") } else { tl!("Create Custom Stamp") };
        let edited = editing.and_then(|i| self.custom_stamps.get(i)).map(|s| (s.category.clone(), s.name.clone()));
        let dialog = HostedParamDialog::new(ctx, DIALOG_KEY, fields, move |fields| {
            ParamDialog::new(DIALOG_KEY, title, create_params(&shown_file, &existing, edited.as_ref()))
                .ok_enabled(fields_ok(fields))
                .values(Bind::bound(fields))
        });
        let id = crate::dialogs::host::open(self, dialog);
        self.stamp_dialog = Some(CreateStampDialog { id, file, data, editing });
    }

    /// The size of the selected stamp on the page in the active tab, as the page is shown (width, height in points).
    pub(crate) fn selected_stamp_size(&self) -> Option<[f64; 2]> {
        let (i, id) = self.active_ids()?;
        let (page, index) = self.views.get(i)?.session.comments.primary()?;
        let doc = self.session.get(id)?;
        let a = doc.info.annotations.iter().find(|a| a.page == page && a.index == index && a.subtype == "Stamp")?;
        // Measured in view space, as placing lays the box out: points as the page is shown, after its /Rotate and
        // /UserUnit.
        let info = doc.info.pages.get(page)?;
        let [r0, r1, r2, r3] = a.rect.map(f64::from);
        let [x0, y0] = info.user_to_view_f64(r0, r1);
        let [x1, y1] = info.user_to_view_f64(r2, r3);
        let size = [(x1 - x0).abs(), (y1 - y0).abs()];
        size.iter().all(|v| STAMP_SIDES.contains(v)).then_some(size)
    }

    /// Give library stamp `i` the selected stamp's size, and say so.
    fn use_selected_size(&mut self, i: usize) {
        let Some(size) = self.selected_stamp_size() else { return };
        let Some(stamp) = self.custom_stamps.get_mut(i) else { return };
        stamp.size = Some(size);
        let unit = self.units;
        let side = |v: f64| format!("{:.*}", unit.decimals(), v * unit.per_point());
        let name = stamp.name.clone();
        self.notify_fmt(
            "{name} is now placed at {w} × {h} {unit}",
            &[("name", &name), ("w", &side(size[0])), ("h", &side(size[1])), ("unit", unit.label())],
        );
    }

    /// Takes the Create Custom Stamp dialog's answer: OK saves the stamp in the library and chooses it.
    pub(crate) fn create_stamp_pass(&mut self, _ctx: &egui::Context) {
        let Some(id) = self.stamp_dialog.as_ref().map(|d| d.id) else { return };
        // `DialogResult` is `#[non_exhaustive]`: whatever is not an OK closes the dialog without a stamp.
        let Some(answer) = self.dialogs.take_by_id::<HostedParamDialog>(id) else { return };
        match answer.ok() {
            Some(result) => {
                if let Some(d) = self.stamp_dialog.take() {
                    self.save_custom_stamp(d, &result.fields);
                }
            }
            None => self.stamp_dialog = None,
        }
    }

    /// Save the dialog's stamp in the library (a new one, or the one it edits) and choose it.
    fn save_custom_stamp(&mut self, d: CreateStampDialog, fields: &DialogFields) {
        let text = |key: &str| fields.text(key).unwrap_or_default().trim().to_string();
        let line = fields.bool(DYNAMIC).unwrap_or(false).then(|| text(LINE)).filter(|l| !l.is_empty());
        let size = size_of(fields);
        if let Some(i) = d.editing {
            let Some(stamp) = self.custom_stamps.get_mut(i) else { return };
            (stamp.line, stamp.size) = (line, size);
            self.quick_tool = QuickTool::CustomStamp(i);
            return;
        }
        self.custom_stamps.push(CustomStamp { category: text(CATEGORY), name: text(NAME), file: d.file, page: 0, data: d.data, line, size });
        self.quick_tool = QuickTool::CustomStamp(self.custom_stamps.len() - 1);
    }
}

/// The size rows' values: whether the size is saved, and `size` (points) shown in `unit`, or an inch square without one.
fn set_size_fields(fields: &mut DialogFields, sized: bool, size: Option<[f64; 2]>, unit: Unit) {
    let [w, h] = size.unwrap_or([72.0, 72.0]);
    fields.set(SIZED, sized);
    fields.set(UNIT, unit_id(unit).to_owned());
    fields.set(WIDTH, w);
    fields.set(HEIGHT, h);
}

/// What the palette's menu does to a stamp.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum StampAction {
    Edit,
    UseSelectedSize,
    NaturalSize,
    Delete,
}

impl PdfCraftApp {}

/// The custom stamps for `persist` (kept small: base64 of each file).
pub(crate) fn encode(stamps: &[CustomStamp]) -> serde_json::Value {
    serde_json::to_value(stamps).unwrap_or_default()
}

/// Read stamps back; malformed entries are dropped.
pub(crate) fn decode(v: &serde_json::Value) -> Vec<CustomStamp> {
    v.as_array()
        .map(|a| a.iter().filter_map(|x| serde_json::from_value::<CustomStamp>(x.clone()).ok()).filter(|s| s.data.len() <= MAX_STAMP_BYTES).collect())
        .unwrap_or_default()
}

/// The pages on screen as the target of a custom stamp dragged from the palette: a drop places it centred under the
/// pointer, as a click with the stamp chosen would.
struct PageDrop<'m> {
    map: &'m PageMap<'m>,
}

impl DropTarget<StampDrag> for PageDrop<'_> {
    /// The stamp, the page it lands on, the point in that page's user space and the page's rect, which the mark shows.
    type Drop = (StampDrag, usize, [f64; 2], egui::Rect);

    fn accept(&self, drag: &StampDrag, at: Pos2, _: DropOperation) -> Option<Self::Drop> {
        let placed = self.map.pages.iter().find(|p| p.rect.contains(at))?;
        let user = self.map.to_user(placed.page, self.map.view.to_doc(at));
        Some((drag.clone(), placed.page, user, placed.rect))
    }

    fn mark(&self, drop: &Self::Drop) -> DropMark {
        DropMark::Into(drop.3)
    }
}

/// The edit of a custom stamp dropped on one of `map`'s pages inside `zone` (the canvas body) in this pass, if any.
pub(crate) fn take_page_drop(ui: &egui::Ui, zone: egui::Rect, map: &PageMap<'_>, author: &str) -> Option<Edit> {
    let zone = DropZone::new(ui.layer_id(), zone);
    let (drag, page, user, _) = drag::zone_target(ui, ui.scope_id().with("custom stamp drop"), zone, &PageDrop { map })?;
    custom_stamp_edit(&drag.stamp, drag.line, author, map, page, user)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A PNG `w` × `h` pixels that records `dpi` (a `pHYs` chunk after the header; the reader skips its CRC).
    fn png(w: u32, h: u32, dpi: Option<f64>) -> Vec<u8> {
        let mut out = Vec::new();
        image::RgbImage::new(w, h).write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png).unwrap();
        if let Some(dpi) = dpi {
            let per_metre = ((dpi / 0.0254).round() as u32).to_be_bytes();
            let mut chunk = 9u32.to_be_bytes().to_vec();
            chunk.extend_from_slice(b"pHYs");
            chunk.extend_from_slice(&per_metre);
            chunk.extend_from_slice(&per_metre);
            chunk.extend_from_slice(&[1, 0, 0, 0, 0]);
            out.splice(33..33, chunk);
        }
        out
    }

    /// #2061: a scan of a seal that records its resolution is offered at its printed size; a picture without one, or
    /// with a screen resolution, at its natural size.
    #[test]
    fn a_new_stamp_offers_the_printed_size_its_scan_records() {
        let printed = offered_size(&png(600, 300, Some(300.0))).unwrap();
        assert!((printed[0] - 144.0).abs() < 0.5 && (printed[1] - 72.0).abs() < 0.5, "two inches by one: {printed:?}");
        let natural = offered_size(&png(600, 300, None)).unwrap();
        assert_eq!(natural, offered_size(&png(600, 300, Some(72.0))).unwrap(), "a screen resolution is not a print size");
        assert!(natural[0] <= 200.0 && natural[0] > printed[0], "natural size, at most 200 pt: {natural:?}");
    }
}
