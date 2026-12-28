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
use craft::ui::runtime::access::{Politeness, announce};
use craft::ui::runtime::env::UnitKind;
use craft::ui::text::NumberField;
use pdfcraft_engine::{Document, Edit, ImageEdit, PageImage};

use crate::canvas::pictures::PageRevisions;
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
    /// Where the panel keeps what it reads of the view's pages and the picture a typed value is held for.
    pub key: egui::Id,
    /// Which generation of each page is current: what the panel read of a page stays until it changes.
    pub revisions: &'a PageRevisions,
}

/// What the panel reads of a page: its images and the opacity each is drawn at (empty when the reader cannot follow
/// the page). Parsing the content is not free, so it is kept until the page's generation changes.
struct PageRead {
    images: Vec<PageImage>,
    opacities: Vec<f64>,
}

fn page_read(ui: &egui::Ui, cx: &Context<'_>, page: usize) -> std::sync::Arc<PageRead> {
    let id = cx.key.with(("page-read", page));
    let generation = cx.revisions.of(page);
    if let Some((seen, read)) = ui.data(|d| d.get_temp::<((u64, u64), std::sync::Arc<PageRead>)>(id))
        && seen == generation
    {
        return read;
    }
    let read = std::sync::Arc::new(PageRead { images: cx.doc.page_images(page), opacities: cx.doc.page_image_opacities(page) });
    ui.data_mut(|d| d.insert_temp(id, (generation, read.clone())));
    read
}

/// The picture a number field of the panel had the keyboard in when last drawn, and where it was then. When the selection
/// clears before the field's blur is seen (a click on empty page), the panel draws it once more so the blur commits.
#[derive(Clone, Copy)]
struct Held {
    page: usize,
    index: usize,
    rect: [f64; 4],
    matrix: [f64; 6],
}

/// The held picture, when the page still has it where it was.
fn held_image(ui: &egui::Ui, cx: &Context<'_>) -> Option<ImageSelection> {
    let held = ui.data(|d| d.get_temp::<Held>(cx.key.with("held")))?;
    let read = page_read(ui, cx, held.page);
    let same = read.images.get(held.index).is_some_and(|img| img.rect == held.rect && img.matrix == held.matrix);
    same.then(|| ImageSelection::at(held.page, held.index))
}

/// Smallest and largest side a typed size may take, in points.
const SIDE: std::ops::RangeInclusive<f64> = 1.0..=14_400.0;
/// Largest offset a typed position may take, in points.
const FAR: f64 = 100_000.0;

/// Draw the panel for what is selected.
pub(crate) fn show(ui: &mut egui::Ui, cx: &Context<'_>) -> Output {
    let mut out = Output::default();
    let live = cx.selection.filter(|_| cx.objects < 2);
    // A picture a field still has the keyboard in is drawn until the blur has committed, whether the click that ends the
    // typing clears the selection or selects another picture (whose fields have other ids).
    let held = held_image(ui, cx).filter(|h| live.is_none_or(|s| (s.page, s.index) != (h.page, h.index)));
    let image = held.as_ref().or(live).and_then(|s| Some((s, page_read(ui, cx, s.page).images.get(s.index)?.clone())));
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
    let mut typing = false;
    Inspector::new(tl!("Properties")).target((sel.page, sel.index)).header(name).kind(kind).show(ui, |ui, _| {
        typing = image_section(ui, cx, sel, &img, &mut out);
    });
    let held_id = cx.key.with("held");
    if typing {
        let held = Held { page: sel.page, index: sel.index, rect: img.rect, matrix: img.matrix };
        ui.data_mut(|d| d.insert_temp(held_id, held));
    } else {
        ui.data_mut(|d| d.remove::<Held>(held_id));
    }
    out
}

/// The rows of a selected image; whether a number field of them has the keyboard.
fn image_section(ui: &mut egui::Ui, cx: &Context<'_>, sel: &ImageSelection, img: &PageImage, out: &mut Output) -> bool {
    let editable = cx.doc.allows_modification();
    let Some(frame) = displayed_frame(cx.doc, sel.page, shown_frame(img)) else { return false };
    if let Some(edit) = frame_rows(ui, cx, sel, img, frame, editable) {
        out.edit = Some(edit);
    }
    match page_read(ui, cx, sel.page).opacities.get(sel.index).copied() {
        Some(opacity) => {
            if let Some(edit) = opacity_row(ui, sel, opacity, editable) {
                out.edit = Some(edit);
            }
        }
        // An opacity the reader could not follow gets no control rather than a guessed 100%, and the panel says so.
        None => {
            Text::new(tl!("The opacity of this image can't be read.").to_owned()).shade(Shade::Muted).show(ui);
        }
    }
    if let Some(edit) = turn_row(ui, sel, cx.rotation, editable) {
        out.edit = Some(edit);
    }
    out.action = file_row(ui, sel, img, cx.doc, editable);
    facts_rows(ui, img, bitmap_axes(cx.doc, sel.page, img.matrix));
    typing_in(ui)
}

/// Whether a text field drawn in `ui` has the keyboard.
fn typing_in(ui: &egui::Ui) -> bool {
    ui.ctx().egui_wants_keyboard_input()
        && ui.memory(|m| m.focused()).and_then(|id| ui.ctx().read_response(id)).is_some_and(|r| ui.min_rect().contains(r.rect.center()))
}

/// Whether the picture sits upright: no turn or mirror, so a box describes it.
fn is_upright(matrix: [f64; 6]) -> bool {
    let [a, b, c, d, ..] = matrix;
    b.abs() < 1e-4 && c.abs() < 1e-4 && a > 0.0 && d > 0.0
}

/// The box the canvas selects the picture by, in user space: an upright picture's placement clipped by its crops, else
/// its placement.
fn shown_frame(img: &PageImage) -> [f64; 4] {
    if is_upright(img.matrix) { crate::canvas::image_selectable_bounds(img) } else { img.rect }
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

/// The edit that puts the picture's frame in the displayed `frame`: when it is upright, a move that scales the placement
/// as the canvas does for a resize of the frame, else the transform between boxes.
fn frame_edit(doc: &Document, sel: &ImageSelection, img: &PageImage, frame: [f64; 4]) -> Option<Edit> {
    let to = user_rect(doc, sel.page, frame)?;
    let from = shown_frame(img);
    if from.iter().zip(to).all(|(a, b)| (a - b).abs() < 1e-6) {
        return None;
    }
    let (w, h) = (from[2] - from[0], from[3] - from[1]);
    if w.abs() < 1e-9 || h.abs() < 1e-9 {
        return None;
    }
    let (sx, sy) = ((to[2] - to[0]) / w, (to[3] - to[1]) / h);
    let change = if is_upright(img.matrix) {
        let at = |x: f64, y: f64| (to[0] + (x - from[0]) * sx, to[1] + (y - from[1]) * sy);
        let (p0, p1) = (at(img.rect[0], img.rect[1]), at(img.rect[2], img.rect[3]));
        let moved = [p0.0, p0.1, p1.0, p1.1];
        if !moved.iter().all(|v| v.is_finite()) {
            return None;
        }
        ImageEdit::Move(moved)
    } else {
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
                if locked {
                    let other = if slot == 2 { 3 } else { 2 };
                    if let Some((edited, paired)) = locked_sides(frame[slot], frame[other], v) {
                        (next[slot], next[other]) = (edited, paired);
                    }
                }
            }
        }
    });
    if Checkbox::new(Bind::bound(&mut locked)).label(tl!("Lock aspect ratio")).enabled(editable).show(ui).response.changed() {
        ui.data_mut(|d| d.insert_temp(lock_id, locked));
    }
    changed.then(|| frame_edit(cx.doc, sel, img, next)).flatten()
}

/// The edited side and its partner when the aspect is locked: the edit is held where the partner stays within `SIDE`.
/// `None` when no edited side keeps both within `SIDE` at this aspect; the caller then lets the aspect give.
fn locked_sides(edited: f64, partner: f64, v: f64) -> Option<(f64, f64)> {
    if edited <= 1e-9 || partner <= 1e-9 {
        return None;
    }
    let ratio = partner / edited;
    let (lo, hi) = ((*SIDE.start()).max(SIDE.start() / ratio), (*SIDE.end()).min(SIDE.end() / ratio));
    if lo > hi {
        return None;
    }
    let held = v.max(lo).min(hi);
    Some((held, held * ratio)).filter(|(a, b)| a.is_finite() && b.is_finite())
}

/// The opacity row, percent: the edit a committed value makes.
fn opacity_row(ui: &mut egui::Ui, sel: &ImageSelection, opacity: f64, editable: bool) -> Option<Edit> {
    let shown = (opacity * 100.0).clamp(0.0, 100.0);
    let out =
        SliderField::new(tl!("Opacity"), Bind::given(shown), 0.0..=100.0).unit("%").unit_kind(UnitKind::Percent).step(1.0).enabled(editable).show(ui);
    let value = out.edit.events.committed().copied()?;
    let alpha = (value / 100.0).clamp(0.0, 1.0);
    // The engine refuses a value this near the current one, so none is sent.
    ((alpha - opacity).abs() > 1e-6).then(|| Edit::EditPageImage { page: sel.page, index: sel.index, change: ImageEdit::Opacity(alpha) })
}

// Lucide names a flip icon after the axis it draws; the flip is named for the direction the picture moves.
const FLIP_HORIZONTAL_ICON: &str = "flip-vertical-2";
const FLIP_VERTICAL_ICON: &str = "flip-horizontal-2";

/// The rotate and flip buttons.
fn turn_row(ui: &mut egui::Ui, sel: &ImageSelection, rotation: u16, editable: bool) -> Option<Edit> {
    let mut change = None;
    let _ = Row::new().show(ui, |ui, _| {
        let flip = |horizontal| ImageEdit::Flip { horizontal: crate::edit_text_ui::flip_user_axis(horizontal, rotation) };
        let buttons = [
            ("rotate_ccw", tl!("Rotate counterclockwise"), tl!("Image rotated counterclockwise"), ImageEdit::Rotate(3)),
            ("rotate_cw", tl!("Rotate clockwise"), tl!("Image rotated clockwise"), ImageEdit::Rotate(1)),
            (FLIP_HORIZONTAL_ICON, tl!("Flip horizontal"), tl!("Image flipped horizontally"), flip(true)),
            (FLIP_VERTICAL_ICON, tl!("Flip vertical"), tl!("Image flipped vertically"), flip(false)),
        ];
        for (icon, label, said, edit) in buttons {
            if IconButton::new(IconId::new(icon)).label(label.to_owned()).enabled(editable).show(ui).clicked() {
                // The picture turns on the page, away from the button, so the turn is announced.
                announce(ui.ctx(), said.to_owned(), Politeness::Polite);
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

/// The lengths in points of the bitmap's own width and height axes, whatever the page's rotation.
fn bitmap_axes(doc: &Document, page: usize, matrix: [f64; 6]) -> Option<[f64; 2]> {
    axis_lengths(doc.info.pages.get(page)?, matrix)
}

fn axis_lengths(info: &pdfcraft_render::PageInfo, matrix: [f64; 6]) -> Option<[f64; 2]> {
    let origin = info.user_to_view_f64(0.0, 0.0);
    let length = |dx: f64, dy: f64| {
        let end = info.user_to_view_f64(dx, dy);
        (end[0] - origin[0]).hypot(end[1] - origin[1])
    };
    let axes = [length(matrix[0], matrix[1]), length(matrix[2], matrix[3])];
    axes.iter().all(|v| v.is_finite()).then_some(axes)
}

/// Read-only facts: the pixels and the resolution they print at.
fn facts_rows(ui: &mut egui::Ui, img: &PageImage, axes: Option<[f64; 2]>) {
    if img.is_form || img.width == 0 || img.height == 0 {
        return;
    }
    let ppi = |pixels: u32, points: f64| (points > 1e-9).then(|| f64::from(pixels) * 72.0 / points);
    let pixels = format!("{} × {}", img.width, img.height);
    let [across, down] = axes.unwrap_or([0.0, 0.0]);
    let resolution = match (ppi(img.width, across), ppi(img.height, down)) {
        (Some(h), Some(v)) => {
            let shown = if (h - v).abs() <= 0.01 * h { format!("{h:.0}") } else { format!("{h:.0} × {v:.0}") };
            crate::i18n::fmt(tl!("{ppi} ppi"), &[("ppi", &shown)])
        }
        _ => "—".to_owned(),
    };
    for (label, value) in [(tl!("Pixels"), pixels), (tl!("Resolution"), resolution)] {
        let _ = Field::new(label.to_owned()).value(value.clone()).show(ui, |ui, _| Text::new(value.clone()).shade(Shade::Muted).show(ui));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_locked_side_held_at_its_limit_keeps_the_aspect() {
        let (w, h) = locked_sides(200.0, 100.0, 1.0).unwrap();
        assert!((w / h - 2.0).abs() < 1e-9, "2:1 kept: {w} x {h}");
        assert!(h >= *SIDE.start() - 1e-9);
        assert_eq!(locked_sides(200.0, 100.0, 100.0), Some((100.0, 50.0)));
        let (w, h) = locked_sides(200.0, 100.0, 20_000.0).unwrap();
        assert!((w / h - 2.0).abs() < 1e-9 && w <= *SIDE.end(), "{w} x {h}");
    }

    #[test]
    fn an_aspect_no_side_pair_can_hold_is_not_locked() {
        for (edited, partner) in [(1.0, 20_000.0), (20_000.0, 1.0), (1.0, 1e9), (1e9, 1.0)] {
            for v in [1.0, 50.0, 14_400.0] {
                assert_eq!(locked_sides(edited, partner, v), None, "{edited}:{partner} at {v}");
            }
        }
    }

    #[test]
    fn resolution_axes_follow_the_bitmap_on_a_turned_page() {
        let info = pdfcraft_render::PageInfo { width: 100.0, height: 200.0, label: String::new(), crop: [0.0, 0.0, 200.0, 100.0], rotation: 90 };
        let [across, down] = axis_lengths(&info, [200.0, 0.0, 0.0, 100.0, 0.0, 0.0]).unwrap();
        assert!((across - 200.0).abs() < 1e-6 && (down - 100.0).abs() < 1e-6, "{across} x {down}");
    }
}
