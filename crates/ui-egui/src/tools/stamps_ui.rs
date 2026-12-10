//! Custom stamps (Add a stamp ▸ Custom stamps ▸ Create): a PDF page or an image saved in the
//! user's stamp library under a category and a name, then placed like any stamp. Also the Stamp
//! tool itself, which places a built-in or a custom stamp with one click.

use std::borrow::Cow;
use std::sync::{Arc, Mutex};

use craft::behavior::{CancelReason, Cursor, CursorIcon, DisplayOrder, ItemSource, Selection, SelectionChange};
use craft::host::{PickRequest, Picked};
use craft::ui::canvas::{CanvasTool, ToolAction, ToolContext, ToolPath, ToolPointer};
use craft::ui::contract::{Bind, CollectionEvent, Entry, Props as _, SelectMode, Show as _, ShowCollection as _, ShowContainer as _};
use craft::ui::dialog::DialogId;
use craft::ui::list::{List, ListRow};
use craft::ui::menu::Menu;
use craft::ui::patterns::form_dialogs::{DialogFields, HostedParamDialog, Param, ParamDialog, ParamKind};
use craft::ui::pickers::ComboBox;
use craft::ui::primitives::Draw;
use craft::ui::sections::Section;
use craft::ui::text::TextField;
use egui::Pos2;
use pdfcraft_engine::{Edit, MarkFile, NewAnnotation, OverlayFont, Shape, StampGroup, StampKind, StampOverlay, Style};
use pdfcraft_render::{RenderConfig, RenderPool, RenderRequest};
use serde::{Deserialize, Serialize};

// PLAN: assumed `PageMap::to_user(&self, page: usize, at: Point) -> [f64; 2]` and `crate::comments::PageMap<'a>` (pdf-comments-w7, A-1)
use crate::comments::PageMap;

use crate::{PdfCraftApp, QuickTool};

/// Stamp files larger than this aren't kept in the library (it lives in the app's settings).
pub const MAX_STAMP_BYTES: usize = 4 << 20;

/// A dynamic text overlaid on a custom stamp's picture (a date): the definition the library
/// keeps, filled in when the stamp is placed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StampOverlaySpec {
    /// The template with `{name}`, `{date}` and `{time}`, filled in when the stamp is placed.
    /// `{date}` and `{time}` take an optional format, as `{date:YYYY-MM-DD}`.
    pub template: String,
    /// The text's centre in the picture, normalised so `[0, 0]` is the bottom-left corner and
    /// `[1, 1]` the top-right.
    pub at: [f32; 2],
    /// The font height as a share of the picture's height.
    pub size: f32,
    /// The fill colour `[r, g, b]`, each 0–1.
    pub color: [f32; 3],
    /// The standard face, by name: `helvetica`, `times` or `courier`.
    pub font: String,
}

impl Default for StampOverlaySpec {
    fn default() -> Self {
        Self { template: DEFAULT_DATE.to_owned(), at: [0.5, 0.5], size: 0.08, color: [0.0, 0.0, 0.0], font: "helvetica".to_owned() }
    }
}

/// The standard face a stamp overlay's font name chooses.
pub(crate) fn overlay_font(name: &str) -> OverlayFont {
    match name {
        "times" => OverlayFont::Times,
        "courier" => OverlayFont::Courier,
        _ => OverlayFont::Helvetica,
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
    /// A dynamic text overlaid on the picture (a date), filled in when the stamp is placed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overlay: Option<StampOverlaySpec>,
    /// Drop a PDF page's own opaque white backdrop when importing it, so the stamp sits on the
    /// page instead of in a white box. On for stamps made before this choice existed.
    #[serde(default = "yes")]
    pub transparent: bool,
}

/// The default of a flag that is on unless a stamp says otherwise.
fn yes() -> bool {
    true
}

/// The line a new dynamic custom stamp offers: what the built-in dynamic stamps write.
pub const DEFAULT_LINE: &str = "By {name} at {time}, {date}";

/// The text a new overlaid custom stamp offers: today's date.
pub const DEFAULT_DATE: &str = "{date}";

/// The key of the Create Custom Stamp dialog, which names it to the dialog host.
const DIALOG_KEY: &str = "comment.stamp";
/// The dialog's field keys.
const CATEGORY: &str = "category";
const NAME: &str = "name";
const OVERLAY: &str = "overlay";
const OVERLAY_TEMPLATE: &str = "overlay_template";
const OVERLAY_AT_X: &str = "overlay_at_x";
const OVERLAY_AT_Y: &str = "overlay_at_y";
const OVERLAY_SIZE: &str = "overlay_size";
const OVERLAY_FONT: &str = "overlay_font";
const OVERLAY_COLOR: &str = "overlay_color";
const TRANSPARENT: &str = "transparent";

/// The named colours the Create dialog offers the overlay text, and their RGB.
const OVERLAY_COLORS: [(&str, [f32; 3]); 6] = [
    ("black", [0.0, 0.0, 0.0]),
    ("white", [1.0, 1.0, 1.0]),
    ("red", [0.8, 0.1, 0.1]),
    ("green", [0.1, 0.6, 0.2]),
    ("blue", [0.1, 0.3, 0.9]),
    ("gray", [0.5, 0.5, 0.5]),
];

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
    overlay: Option<StampOverlay>,
    author: String,
    map: &'a PageMap<'a>,
    press: &'a mut Option<StampPress>,
    placed: Option<Edit>,
}

impl<'a> StampTool<'a> {
    /// A tool placing `choice`. `by_line` is the built-in dynamic stamps' line, `line` a custom stamp's own and
    /// `overlay` its overlaid dynamic text, all already filled in for now; `map` holds the pages on screen and the
    /// document's page geometry, which lays out a built-in stamp in view space, and takes a pointer to the page's
    /// user space, whatever the view's rotation. `press` is the session's slot for the tool's press.
    pub(crate) fn new(
        choice: StampChoice,
        by_line: String,
        line: Option<String>,
        overlay: Option<StampOverlay>,
        author: String,
        map: &'a PageMap<'a>,
        press: &'a mut Option<StampPress>,
    ) -> Self {
        Self { choice, by_line, line, overlay, author, map, press, placed: None }
    }

    /// The edit a click placed, once; the canvas applies it.
    pub fn placed(&mut self) -> Option<Edit> {
        self.placed.take()
    }

    /// The edit that places the stamp at `user` on `page`.
    fn edit_at(&self, page: usize, user: [f64; 2]) -> Option<Edit> {
        match &self.choice {
            StampChoice::Builtin(kind) => {
                let info = self.map.info.pages.get(page)?;
                // Laid out in view space, so the stamp is upright as the page is shown.
                let [vx, vy] = info.user_to_view(user[0] as f32, user[1] as f32);
                let (w, h) = kind.size();
                let a = info.view_to_user((f64::from(vx) - w / 2.0) as f32, (f64::from(vy) - h / 2.0) as f32);
                let b = info.view_to_user((f64::from(vx) + w / 2.0) as f32, (f64::from(vy) + h / 2.0) as f32);
                let rect = [f64::from(a[0].min(b[0])), f64::from(a[1].min(b[1])), f64::from(a[0].max(b[0])), f64::from(a[1].max(b[1]))];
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
            StampChoice::Custom(stamp) => Some(Edit::AddCustomStamp {
                page,
                rect: [user[0], user[1], user[0], user[1]],
                name: stamp.name.clone(),
                file: MarkFile { name: stamp.file.clone(), bytes: stamp.data.clone(), page: stamp.page },
                author: self.author.clone(),
                line: self.line.clone(),
                overlay: self.overlay.clone(),
                transparent: stamp.transparent,
                // A seal drawn on a letter page is stamped at the seal's own size and centre.
                crop_to_content: true,
            }),
        }
    }
}

impl CanvasTool for StampTool<'_> {
    fn press(&mut self, pointer: &ToolPointer, _cx: &mut ToolContext<'_>) -> ToolAction {
        let Some(placed) = self.map.pages.iter().find(|p| p.rect.contains(pointer.pos)) else { return ToolAction::Ignored };
        // The page's own view space, then its user space: the place the click names, whatever the
        // zoom, pan and view rotation (what every other tool reads it with).
        let at = placed.to_page(pointer.pos);
        let Some(info) = self.map.info.pages.get(placed.page) else { return ToolAction::Ignored };
        let u = info.view_to_user(at.x as f32, at.y as f32);
        let user = [f64::from(u[0]), f64::from(u[1])];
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

/// The Create Custom Stamp dialog the app keeps while it is open: the dialog's id and the file it makes a stamp of.
/// The category, name and line live in the dialog's own fields.
pub struct CreateStampDialog {
    /// The hosted dialog's id.
    pub id: DialogId,
    /// The chosen file's name.
    pub file: String,
    /// The chosen file's bytes.
    pub data: Arc<Vec<u8>>,
}

/// The categories of the library, sorted and without repeats.
fn categories(stamps: &[CustomStamp]) -> Vec<String> {
    let mut c: Vec<String> = stamps.iter().map(|s| s.category.clone()).collect();
    c.sort();
    c.dedup();
    c
}

/// A preview of the stamp's base (an image or the first page of a PDF), kept whole so egui fits
/// it to the preview box.
fn decode_stamp_preview(bytes: &[u8]) -> Option<egui::ColorImage> {
    if bytes.len() >= 5 && &bytes[..5] == b"%PDF-" {
        return render_pdf_preview(bytes);
    }
    let img = craft_image_codecs::decode(bytes).ok()?;
    let (w, h) = (img.width() as usize, img.height() as usize);
    if w == 0 || h == 0 {
        return None;
    }
    let rgba = img.to_rgba8();
    Some(egui::ColorImage::from_rgba_unmultiplied([w, h], &rgba))
}

/// The first page of a PDF rendered synchronously, as the create dialog's preview of a PDF stamp.
/// The page clears to transparent, so only its artwork shows over the dialog (a seal, not a page).
fn render_pdf_preview(bytes: &[u8]) -> Option<egui::ColorImage> {
    let config = RenderConfig { transparent: true, ..RenderConfig::default() };
    let pool = RenderPool::new(Arc::new(bytes.to_vec()), 1, config).without_replacements();
    pool.set_queue(vec![RenderRequest { page: 0, scale: 1.0, tag: 1, ..Default::default() }]);
    for _ in 0..1000 {
        match pool.try_recv() {
            Some(out) if out.request.page == 0 => {
                if out.error.is_some() || out.width == 0 || out.height == 0 {
                    return None;
                }
                return Some(egui::ColorImage::from_rgba_premultiplied([out.width as usize, out.height as usize], &out.rgba));
            }
            Some(_) => {}
            None if pool.is_inline() => return None,
            None => std::thread::sleep(std::time::Duration::from_millis(4)),
        }
    }
    None
}

/// The preview that positions a custom stamp's overlaid date: the stamp's own picture (or a
/// placeholder when none could be decoded), with the date drawn at `at` (its centre; `[0, 0]`
/// bottom-left, `[1, 1]` top-right), in the chosen font and colour. Dragging moves it, and the
/// position and the font size are kept in the dialog's fields.
fn overlay_preview(
    ui: &mut egui::Ui,
    fields: &mut DialogFields,
    preview: Option<Arc<egui::ColorImage>>,
    texture: Arc<Mutex<Option<egui::TextureHandle>>>,
    date: pdfcraft_engine::StampDate,
    author: &str,
) -> egui::Response {
    let mut at = [
        fields.text(OVERLAY_AT_X).and_then(|s| s.parse::<f32>().ok()).unwrap_or(0.5),
        fields.text(OVERLAY_AT_Y).and_then(|s| s.parse::<f32>().ok()).unwrap_or(0.5),
    ];
    let size = fields.text(OVERLAY_SIZE).and_then(|s| s.parse::<f32>().ok()).unwrap_or(0.08);
    // The text's colour and face, as the dialog's own rows chose them.
    let rgb = overlays_color(fields.text(OVERLAY_COLOR).unwrap_or("black"));
    let color = egui::Color32::from_rgb((rgb[0] * 255.0).round() as u8, (rgb[1] * 255.0).round() as u8, (rgb[2] * 255.0).round() as u8);
    let monospace = fields.text(OVERLAY_FONT) == Some("courier");
    // The box follows the picture's shape, so the picture fills it and the date lands where it will.
    let (bw, bh) = match &preview {
        Some(img) if img.size[0] > 0 && img.size[1] > 0 => {
            let k = (MAX_PREVIEW.0 / img.size[0] as f32).min(MAX_PREVIEW.1 / img.size[1] as f32);
            ((img.size[0] as f32 * k).max(1.0), (img.size[1] as f32 * k).max(1.0))
        }
        _ => MAX_PREVIEW,
    };
    let (rect, response) = ui.allocate_exact_size(egui::vec2(bw, bh), egui::Sense::drag());
    let painter = ui.painter();
    // The picture occupies the whole box (the box was sized to its shape).
    let picture = rect;
    if let Some(img) = &preview {
        let tex_id = {
            let mut cache = texture.lock().unwrap_or_else(|e| e.into_inner());
            cache.get_or_insert_with(|| ui.ctx().load_texture("stamp-preview", (**img).clone(), egui::TextureOptions::LINEAR)).id()
        };
        painter.image(tex_id, picture, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), egui::Color32::WHITE);
    } else {
        painter.rect_filled(rect, 4.0, egui::Color32::from_gray(48));
    }
    // The date filled in as a placement would write it, so the preview shows real text.
    let template = pdfcraft_engine::stamp_text(fields.text(OVERLAY_TEMPLATE).unwrap_or(DEFAULT_DATE), author, date);
    let fs = (size * picture.height()).clamp(6.0, picture.height() * 0.9);
    // The picture's y runs up, the screen's down: flip it.
    let centre = egui::pos2(picture.left() + at[0] * picture.width(), picture.bottom() - at[1] * picture.height());
    let font = if monospace { egui::FontId::monospace(fs) } else { egui::FontId::proportional(fs) };
    painter.text(centre, egui::Align2::CENTER_CENTER, template, font, color);
    if response.dragged()
        && let Some(pointer) = ui.input(|i| i.pointer.latest_pos())
    {
        at[0] = ((pointer.x - picture.left()) / picture.width()).clamp(0.0, 1.0);
        at[1] = (1.0 - (pointer.y - picture.top()) / picture.height()).clamp(0.0, 1.0);
        fields.set(OVERLAY_AT_X, at[0].to_string());
        fields.set(OVERLAY_AT_Y, at[1].to_string());
    }
    response
}

/// The largest box the position preview takes, in points; the picture keeps its shape inside it.
const MAX_PREVIEW: (f32, f32) = (240.0, 200.0);

/// The RGB a named overlay colour stands for; an unknown name is black.
fn overlays_color(name: &str) -> [f32; 3] {
    OVERLAY_COLORS.iter().find(|(n, _)| *n == name).map(|(_, rgb)| *rgb).unwrap_or([0.0, 0.0, 0.0])
}

/// The colour swatches of the Create dialog: one row of named colours; the chosen one is outlined.
fn color_swatches(ui: &mut egui::Ui, fields: &mut DialogFields) -> egui::Response {
    let mut current = fields.text(OVERLAY_COLOR).unwrap_or("black").to_string();
    let mut response = ui.allocate_exact_size(egui::vec2(0.0, 0.0), egui::Sense::hover()).1;
    ui.horizontal(|ui| {
        for (name, rgb) in OVERLAY_COLORS {
            let color = egui::Color32::from_rgb((rgb[0] * 255.0).round() as u8, (rgb[1] * 255.0).round() as u8, (rgb[2] * 255.0).round() as u8);
            let (rect, resp) = ui.allocate_exact_size(egui::vec2(22.0, 22.0), egui::Sense::click());
            ui.painter().rect_filled(rect, 3.0, color);
            if current == name {
                ui.painter().rect_stroke(rect, 3.0, egui::Stroke::new(2.0, egui::Color32::LIGHT_GRAY), egui::StrokeKind::Inside);
            }
            if resp.clicked() {
                current = name.to_string();
            }
            response = resp.on_hover_text(name);
        }
    });
    fields.set(OVERLAY_COLOR, current);
    response
}

/// The dialog's rows over `file`, the existing `categories`, the decoded base `preview`, and the
/// `date`/`author` the preview fills a dynamic date with.
fn create_params(
    file: &str,
    categories: &[String],
    preview: Option<Arc<egui::ColorImage>>,
    date: pdfcraft_engine::StampDate,
    author: String,
) -> Vec<Param> {
    let categories = categories.to_vec();
    let texture: Arc<Mutex<Option<egui::TextureHandle>>> = Arc::new(Mutex::new(None));
    vec![
        Param::read_only_text("file", "", crate::i18n::fmt(tl!("From {file}"), &[("file", file)])).full_width(),
        Param::custom(CATEGORY, tl!("Category"), move |ui, fields, _| {
            let entries: Vec<Entry<String>> = categories.iter().map(|c| Entry::new(c.clone(), c.clone())).collect();
            let mut value = fields.text(CATEGORY).unwrap_or_default().to_owned();
            let shown = ComboBox::new(tl!("Category"), Bind::bound(&mut value), &entries).placeholder(tl!("My stamps")).show(ui);
            fields.set(CATEGORY, value);
            shown.edit.response
        }),
        Param::new(NAME, tl!("Name"), ParamKind::text("")),
        // A PDF page's own white backdrop is dropped, so the stamp sits on the page.
        Param::new(TRANSPARENT, tl!("Transparent background"), ParamKind::bool(true)),
        // A dynamic date overlaid on the picture, positioned by dragging in the preview.
        Param::new(OVERLAY, tl!("Add a date on the picture"), ParamKind::bool(false)),
        Param::custom(OVERLAY_TEMPLATE, tl!("Date"), |ui, fields, _| {
            let mut value = fields.text(OVERLAY_TEMPLATE).unwrap_or_default().to_owned();
            let shown = TextField::new(tl!("Date"), Bind::bound(&mut value)).limit(pdfcraft_engine::MAX_STAMP_LINE).show(ui);
            fields.set(OVERLAY_TEMPLATE, value);
            shown.response
        })
        .visible_when(OVERLAY, true),
        Param::custom("overlay_preview", tl!("Position"), move |ui, fields, _| {
            overlay_preview(ui, fields, preview.clone(), texture.clone(), date, &author)
        })
        .visible_when(OVERLAY, true),
        Param::custom("overlay_size", tl!("Size"), |ui, fields, _| {
            let mut value = fields.text(OVERLAY_SIZE).and_then(|s| s.parse::<f32>().ok()).unwrap_or(0.08);
            let response = ui.add(egui::Slider::new(&mut value, 0.01..=0.5).text(tl!("Size")));
            fields.set(OVERLAY_SIZE, value.to_string());
            response
        })
        .visible_when(OVERLAY, true),
        Param::custom("overlay_font", tl!("Font"), |ui, fields, _| {
            let entries: Vec<Entry<String>> = [("helvetica", "Helvetica"), ("times", "Times Roman"), ("courier", "Courier")]
                .iter()
                .map(|(k, v)| Entry::new((*k).to_string(), (*v).to_string()))
                .collect();
            let mut value = fields.text(OVERLAY_FONT).unwrap_or("helvetica").to_string();
            let shown = ComboBox::new(tl!("Font"), Bind::bound(&mut value), &entries).show(ui);
            fields.set(OVERLAY_FONT, value);
            shown.edit.response
        })
        .visible_when(OVERLAY, true),
        Param::custom("overlay_color", tl!("Color"), |ui, fields, _| color_swatches(ui, fields)).visible_when(OVERLAY, true),
        Param::read_only_text(
            "hint",
            "",
            tl!("{date} becomes today's date, or write a format such as {date:YYYY-MM-DD}; drag it to where it belongs on the picture."),
        )
        .full_width()
        .visible_when(OVERLAY, true),
    ]
}

/// Whether the dialog's values make a stamp: a category and a name, and a date when one is asked for.
fn fields_ok(fields: &DialogFields) -> bool {
    let filled = |key: &str| fields.text(key).is_some_and(|t| !t.trim().is_empty());
    filled(CATEGORY) && filled(NAME) && (!fields.bool(OVERLAY).unwrap_or(false) || filled(OVERLAY_TEMPLATE))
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
    let (mut choose, mut remove) = (None, None);
    Section::fixed(tl!("Custom")).id_salt("custom-stamps").show(ui, |ui, _| {
        let out = List::new(tl!("Custom stamps")).natural_height(true).select(SelectMode::Single).selection(Bind::bound(&mut selection)).show_items(
            ui,
            &rows,
            &mut |key, item| match key {
                PaletteKey::Heading(_) => ListRow::new(rows.text(item.at).unwrap_or_default().into_owned()).section_heading().state(item.row.clone()),
                PaletteKey::Stamp(_) => ListRow::new(rows.text(item.at).unwrap_or_default().into_owned()).state(item.row.clone()),
            },
        );
        for event in out.events {
            match event {
                CollectionEvent::Selection(SelectionChange::Set(keys)) => {
                    if let Some(PaletteKey::Stamp(i)) = keys.last() {
                        choose = Some(*i);
                    }
                }
                CollectionEvent::Selection(SelectionChange::Toggle(PaletteKey::Stamp(i))) => choose = Some(i),
                _ => {}
            }
        }
        let stamp = out.menu.as_ref().and_then(|m| match m.key {
            PaletteKey::Stamp(i) => Some(i),
            PaletteKey::Heading(_) => None,
        });
        if let Some(i) = stamp {
            let picked = Menu::context(tl!("Custom stamp"), &out.response).pick(ui, &[Entry::new(i, tl!("Delete stamp"))]);
            if picked.picked.is_some() {
                remove = Some(i);
            }
        }
    });
    if let Some(i) = choose {
        app.quick_tool = QuickTool::CustomStamp(i);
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

        let name = file.rsplit_once('.').map_or(file.as_str(), |(s, _)| s).to_string();
        let category = self.custom_stamps.last().map(|s| s.category.clone()).unwrap_or_else(|| "My stamps".into());
        let existing = categories(&self.custom_stamps);
        let fields = DialogFields::from_pairs([
            (CATEGORY, category),
            (NAME, name),
            (OVERLAY_TEMPLATE, DEFAULT_DATE.to_owned()),
            (OVERLAY_AT_X, "0.5".to_owned()),
            (OVERLAY_AT_Y, "0.5".to_owned()),
            (OVERLAY_SIZE, "0.08".to_owned()),
            (OVERLAY_FONT, "helvetica".to_owned()),
            (OVERLAY_COLOR, "black".to_owned()),
        ]);
        let shown_file = file.clone();
        // The preview draws the stamp as it will be placed: white backdrop dropped, cut to its artwork.
        let source = pdfcraft_engine::page_as_stamp_source(&bytes, 0).unwrap_or_else(|| bytes.clone());
        let preview: Option<Arc<egui::ColorImage>> = decode_stamp_preview(&source).map(Arc::new);
        // The date and author the preview's dynamic text is filled with (a placement fills its own now).
        let date = self.session.stamp_date();
        let author = self.comment_prefs.author.clone();
        let dialog = HostedParamDialog::new(ctx, DIALOG_KEY, fields, move |fields| {
            ParamDialog::new(DIALOG_KEY, tl!("Create Custom Stamp"), create_params(&shown_file, &existing, preview.clone(), date, author.clone()))
                .ok_enabled(fields_ok(fields))
                .values(Bind::bound(fields))
        });
        let id = crate::dialogs::host::open(self, dialog);
        self.stamp_dialog = Some(CreateStampDialog { id, file, data: Arc::new(bytes) });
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

    /// Save the dialog's stamp in the library and choose it.
    fn save_custom_stamp(&mut self, d: CreateStampDialog, fields: &DialogFields) {
        let text = |key: &str| fields.text(key).unwrap_or_default().trim().to_string();
        let parse = |key: &str, fallback: f32| fields.text(key).and_then(|s| s.parse::<f32>().ok()).unwrap_or(fallback);
        let color = overlays_color(fields.text(OVERLAY_COLOR).unwrap_or("black"));
        let overlay = fields.bool(OVERLAY).unwrap_or(false).then(|| StampOverlaySpec {
            template: text(OVERLAY_TEMPLATE),
            at: [parse(OVERLAY_AT_X, 0.5).clamp(0.0, 1.0), parse(OVERLAY_AT_Y, 0.5).clamp(0.0, 1.0)],
            size: parse(OVERLAY_SIZE, 0.08).clamp(0.01, 1.0),
            color,
            font: text(OVERLAY_FONT),
        });
        let transparent = fields.bool(TRANSPARENT).unwrap_or(true);
        self.custom_stamps.push(CustomStamp {
            category: text(CATEGORY),
            name: text(NAME),
            file: d.file,
            page: 0,
            data: d.data,
            line: None,
            overlay,
            transparent,
        });
        self.quick_tool = QuickTool::CustomStamp(self.custom_stamps.len() - 1);
    }
}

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
