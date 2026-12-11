//! The Properties side panel: the selected object's frame and look, edited through the commands the canvas and its
//! menu run. A section per kind of object; images only so far.

use craft::behavior::IconId;
use craft::ui::buttons::{Button, IconButton};
use craft::ui::choice::Checkbox;
use craft::ui::contract::{Bind, Props as _, Show as _, ShowContainer as _};
use craft::ui::display::{Shade, Text};
use craft::ui::form::{Field, FieldGroup, SliderField};
use craft::ui::layout_components::Row;
use craft::ui::patterns::panels::Inspector;
use craft::ui::runtime::env::UnitKind;
use craft::ui::text::NumberField;
use pdfcraft_engine::{Document, Edit, ImageEdit, PageImage};

use crate::edit_text_ui::ImageSelection;
use crate::units::Unit;

/// What the panel asks the app to run after the pass.
#[derive(Default)]
pub(crate) struct Output {
    /// One engine edit, a committed value.
    pub edit: Option<Edit>,
    /// A file action the canvas menu also has.
    pub action: Option<FileAction>,
}

/// An action on the selected picture that opens a dialog.
#[derive(Clone, Copy)]
pub(crate) enum FileAction {
    Replace(usize, usize),
    Save(usize, usize),
}

/// What the panel reads of the app.
pub(crate) struct Context<'a> {
    pub doc: &'a Document,
    pub selection: Option<&'a ImageSelection>,
    /// How many objects the Edit tool has selected together.
    pub objects: usize,
    pub units: Unit,
    /// The page's rotation plus the view's, for the flip axes.
    pub rotation: u16,
}

/// Smallest and largest side a typed size may take, in points.
const SIDE: std::ops::RangeInclusive<f64> = 1.0..=14_400.0;
/// Largest offset a typed position may take, in points.
const FAR: f64 = 100_000.0;

/// Draw the panel for what is selected.
pub(crate) fn show(ui: &mut egui::Ui, cx: &Context<'_>) -> Output {
    let mut out = Output::default();
    let image = cx.selection.filter(|_| cx.objects < 2).and_then(|s| Some((s, cx.doc.page_images(s.page).into_iter().nth(s.index)?)));
    let Some((sel, img)) = image else {
        let empty = if cx.objects >= 2 {
            crate::i18n::trn(crate::i18n::current(), cx.objects as u64, "{n} object selected", "{n} objects selected")
        } else {
            tl!("Select an image to see its properties.").to_owned()
        };
        Inspector::new(tl!("Properties")).empty(empty).show(ui, |_, _| {});
        return out;
    };
    let kind = if img.is_form { tl!("Artwork") } else { tl!("Image") };
    let name = crate::i18n::fmt(tl!("{kind} {n}"), &[("kind", kind), ("n", &(sel.index + 1).to_string())]);
    Inspector::new(tl!("Properties")).target((sel.page, sel.index)).header(name).kind(kind).show(ui, |ui, _| {
        image_section(ui, cx, sel, &img, &mut out);
    });
    out
}

/// The rows of a selected image.
fn image_section(ui: &mut egui::Ui, cx: &Context<'_>, sel: &ImageSelection, img: &PageImage, out: &mut Output) {
    let editable = cx.doc.allows_modification();
    let Some(frame) = displayed_frame(cx.doc, sel.page, img.rect) else { return };
    if let Some(edit) = frame_rows(ui, cx, sel, img, frame, editable) {
        out.edit = Some(edit);
    }
    let opacity = cx.doc.page_image_opacities(sel.page).get(sel.index).copied().unwrap_or(1.0);
    if let Some(edit) = opacity_row(ui, sel, opacity, editable) {
        out.edit = Some(edit);
    }
    if let Some(edit) = turn_row(ui, sel, cx.rotation, editable) {
        out.edit = Some(edit);
    }
    out.action = file_row(ui, sel, img, cx.doc, editable);
    facts_rows(ui, img, frame);
}

/// The image's box as the page shows it, in points from the top left: x, y, width, height.
fn displayed_frame(doc: &Document, page: usize, rect: [f64; 4]) -> Option<[f64; 4]> {
    let info = doc.info.pages.get(page)?;
    let a = info.user_to_view_f64(rect[0], rect[1]);
    let b = info.user_to_view_f64(rect[2], rect[3]);
    let frame = [a[0].min(b[0]), a[1].min(b[1]), (a[0] - b[0]).abs(), (a[1] - b[1]).abs()];
    frame.iter().all(|v| v.is_finite()).then_some(frame)
}

/// The user-space box of a displayed frame.
fn user_rect(doc: &Document, page: usize, frame: [f64; 4]) -> Option<[f64; 4]> {
    let info = doc.info.pages.get(page)?;
    let a = info.view_to_user_f64(frame[0], frame[1]);
    let b = info.view_to_user_f64(frame[0] + frame[2], frame[1] + frame[3]);
    let rect = [a[0].min(b[0]), a[1].min(b[1]), a[0].max(b[0]), a[1].max(b[1])];
    rect.iter().all(|v| v.is_finite()).then_some(rect)
}

/// The edit that puts the picture in the displayed `frame`: a move when it is upright, else the transform between boxes.
fn frame_edit(doc: &Document, sel: &ImageSelection, img: &PageImage, frame: [f64; 4]) -> Option<Edit> {
    let to = user_rect(doc, sel.page, frame)?;
    let from = img.rect;
    if from.iter().zip(to).all(|(a, b)| (a - b).abs() < 1e-6) {
        return None;
    }
    let [a, b, c, d, ..] = img.matrix;
    let upright = b.abs() < 1e-4 && c.abs() < 1e-4 && a > 0.0 && d > 0.0;
    let change = if upright {
        ImageEdit::Move(to)
    } else {
        let (w, h) = (from[2] - from[0], from[3] - from[1]);
        if w.abs() < 1e-9 || h.abs() < 1e-9 {
            return None;
        }
        let (sx, sy) = ((to[2] - to[0]) / w, (to[3] - to[1]) / h);
        ImageEdit::Transform([sx, 0.0, 0.0, sy, to[0] - sx * from[0], to[1] - sy * from[1]])
    };
    Some(Edit::EditPageImage { page: sel.page, index: sel.index, change })
}

fn unit_kind(unit: Unit) -> UnitKind {
    crate::dialogs::pageboxes::unit_kind(unit)
}

/// One length row in the app's unit: the committed value in points.
fn length_row(ui: &mut egui::Ui, label: &str, points: f64, unit: Unit, range: std::ops::RangeInclusive<f64>, editable: bool) -> Option<f64> {
    let k = unit.per_point();
    let (lo, hi) = (range.start() * k, range.end() * k);
    let field = Field::new(label.to_owned()).show(ui, |ui, _| {
        NumberField::new(label.to_owned(), Bind::given(Some(points * k)))
            .unit_kind(unit_kind(unit))
            .unit(unit.label())
            .range(lo..=hi)
            .step(unit.speed())
            .enabled(editable)
            .show(ui)
            .edit
    });
    let committed = field.inner.as_ref().and_then(|edit| edit.events.committed()).copied()??;
    (committed.is_finite() && k > 0.0).then_some(committed / k)
}

/// Position and size rows and the aspect lock; the edit a committed value makes.
fn frame_rows(ui: &mut egui::Ui, cx: &Context<'_>, sel: &ImageSelection, img: &PageImage, frame: [f64; 4], editable: bool) -> Option<Edit> {
    let lock_id = ui.scope_id().with("properties-lock-aspect");
    let mut locked = ui.data(|d| d.get_temp::<bool>(lock_id)).unwrap_or(true);
    let mut next = frame;
    let (unit, mut changed) = (cx.units, false);
    FieldGroup::new(tl!("Frame").to_owned()).show(ui, |ui, _| {
        for (slot, label) in [(0, tl!("X")), (1, tl!("Y"))] {
            if let Some(v) = length_row(ui, label, frame[slot], unit, -FAR..=FAR, editable) {
                next[slot] = v;
                changed = true;
            }
        }
        for (slot, label) in [(2, tl!("Width")), (3, tl!("Height"))] {
            if let Some(v) = length_row(ui, label, frame[slot], unit, SIDE, editable) {
                next[slot] = v;
                changed = true;
                if locked && frame[slot] > 1e-9 {
                    let other = if slot == 2 { 3 } else { 2 };
                    next[other] = (frame[other] * v / frame[slot]).clamp(*SIDE.start(), *SIDE.end());
                }
            }
        }
    });
    if Checkbox::new(Bind::bound(&mut locked)).label(tl!("Lock aspect ratio")).enabled(editable).show(ui).response.changed() {
        ui.data_mut(|d| d.insert_temp(lock_id, locked));
    }
    changed.then(|| frame_edit(cx.doc, sel, img, next)).flatten()
}

/// The opacity row, percent: the edit a committed value makes.
fn opacity_row(ui: &mut egui::Ui, sel: &ImageSelection, opacity: f64, editable: bool) -> Option<Edit> {
    let shown = (opacity * 100.0).clamp(0.0, 100.0);
    let out =
        SliderField::new(tl!("Opacity"), Bind::given(shown), 0.0..=100.0).unit("%").unit_kind(UnitKind::Percent).step(1.0).enabled(editable).show(ui);
    let value = out.edit.events.committed().copied()?;
    let alpha = (value / 100.0).clamp(0.0, 1.0);
    ((alpha - opacity).abs() > 1e-9).then(|| Edit::EditPageImage { page: sel.page, index: sel.index, change: ImageEdit::Opacity(alpha) })
}

// Lucide names a flip icon after the axis it draws; the flip is named for the direction the picture moves.
const FLIP_HORIZONTAL_ICON: &str = "flip-vertical-2";
const FLIP_VERTICAL_ICON: &str = "flip-horizontal-2";

/// The rotate and flip buttons.
fn turn_row(ui: &mut egui::Ui, sel: &ImageSelection, rotation: u16, editable: bool) -> Option<Edit> {
    let mut change = None;
    let _ = Row::new().show(ui, |ui, _| {
        let buttons = [
            ("rotate_ccw", tl!("Rotate counterclockwise"), ImageEdit::Rotate(3)),
            ("rotate_cw", tl!("Rotate clockwise"), ImageEdit::Rotate(1)),
            (FLIP_HORIZONTAL_ICON, tl!("Flip horizontal"), ImageEdit::Flip { horizontal: crate::edit_text_ui::flip_user_axis(true, rotation) }),
            (FLIP_VERTICAL_ICON, tl!("Flip vertical"), ImageEdit::Flip { horizontal: crate::edit_text_ui::flip_user_axis(false, rotation) }),
        ];
        for (icon, label, edit) in buttons {
            if IconButton::new(IconId::new(icon)).label(label.to_owned()).enabled(editable).show(ui).clicked() {
                change = Some(edit);
            }
        }
    });
    change.map(|change| Edit::EditPageImage { page: sel.page, index: sel.index, change })
}

/// Replace image and Save image as, for a picture that is a bitmap.
fn file_row(ui: &mut egui::Ui, sel: &ImageSelection, img: &PageImage, doc: &Document, editable: bool) -> Option<FileAction> {
    if img.is_form {
        return None;
    }
    let mut action = None;
    let _ = Row::new().wrap(true).show(ui, |ui, _| {
        if Button::new(tl!("Replace image").to_owned()).enabled(editable).show(ui).clicked() {
            action = Some(FileAction::Replace(sel.page, sel.index));
        }
        if Button::new(tl!("Save image as…").to_owned()).enabled(doc.allows_copying()).show(ui).clicked() {
            action = Some(FileAction::Save(sel.page, sel.index));
        }
    });
    action
}

/// Read-only facts: the pixels and the resolution they print at.
fn facts_rows(ui: &mut egui::Ui, img: &PageImage, frame: [f64; 4]) {
    if img.is_form || img.width == 0 || img.height == 0 {
        return;
    }
    let ppi = |pixels: u32, points: f64| (points > 1e-9).then(|| f64::from(pixels) * 72.0 / points);
    let pixels = format!("{} × {}", img.width, img.height);
    let resolution = match (ppi(img.width, frame[2]), ppi(img.height, frame[3])) {
        (Some(h), Some(v)) => {
            let shown = if (h - v).abs() <= 0.01 * h { format!("{h:.0}") } else { format!("{h:.0} × {v:.0}") };
            crate::i18n::fmt(tl!("{ppi} ppi"), &[("ppi", &shown)])
        }
        _ => "—".to_owned(),
    };
    for (label, value) in [(tl!("Pixels"), pixels), (tl!("Resolution"), resolution)] {
        let _ = Field::new(label.to_owned()).show(ui, |ui, _| Text::new(value.clone()).shade(Shade::Muted).show(ui));
    }
}
