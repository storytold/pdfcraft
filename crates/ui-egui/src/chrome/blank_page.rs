//! The blank-page window (`page.blank_window`): a floating blank page over the document, moved
//! and resized like any window. Draw on it freehand, then put it into the open document: the
//! drawing becomes a real inserted blank page (at the current page's size) carrying the strokes
//! as ink, one undo step — the page then lives in the document's tab like any other. With no
//! document open the window still draws; inserting waits for one, and says so on its button.

use craft::ui::buttons::Button;
use craft::ui::contract::{Props as _, Show as _};
use pdfcraft_engine::Edit;

use crate::PdfCraftApp;

/// The blank-page window's state: whether it shows, and what was drawn on it, as strokes in
/// page fractions (0 across, 0 down from the top), so resizing the window never stretches them.
#[derive(Clone, Debug, Default)]
pub(crate) struct BlankPage {
    /// Whether the window shows.
    pub open: bool,
    /// The drawn strokes, each a run of page-fraction points.
    pub strokes: Vec<Vec<[f32; 2]>>,
}

impl BlankPage {
    /// The strokes as PDF user-space points on a page box of `box_` ([x0, y0, x1, y1]), origin
    /// at the box's bottom-left as PDF writes it (the window draws from its top-left).
    fn user_strokes(&self, box_: [f64; 4]) -> Vec<Vec<[f64; 2]>> {
        let (width, height) = ((box_[2] - box_[0]).abs(), (box_[3] - box_[1]).abs());
        let (left, top) = (box_[0].min(box_[2]), box_[1].max(box_[3]));
        self.strokes
            .iter()
            .filter(|stroke| !stroke.is_empty())
            .map(|stroke| stroke.iter().map(|[x, y]| [left + f64::from(*x) * width, top - f64::from(*y) * height]).collect())
            .collect()
    }
}

/// Shows the blank-page window while it is open.
pub(crate) fn show(app: &mut PdfCraftApp, ui: &mut egui::Ui) {
    if !app.blank_page.open {
        return;
    }
    let mut open = true;
    egui::Window::new(tl!("Blank page").to_string())
        .id(ui.scope_id().with("pdfcraft-blank-page"))
        .open(&mut open)
        .default_pos(egui::pos2(120.0, 96.0))
        .default_size(egui::vec2(360.0, 500.0))
        .min_width(200.0)
        .min_height(220.0)
        .resizable(true)
        .movable(true)
        .show(ui.ctx(), |ui| {
            let insertable = app.active_ids().is_some();
            ui.horizontal(|ui| {
                if Button::new(tl!("Insert into document").to_string()).enabled(insertable).show(ui).clicked() {
                    insert(app, ui.ctx());
                }
                if Button::new(tl!("Undo stroke").to_string()).enabled(!app.blank_page.strokes.is_empty()).show(ui).clicked() {
                    app.blank_page.strokes.pop();
                }
                if Button::new(tl!("Clear").to_string()).enabled(!app.blank_page.strokes.is_empty()).show(ui).clicked() {
                    app.blank_page.strokes.clear();
                }
            });
            if !insertable {
                let _ = craft::ui::display::Text::new(tl!("Open a document to insert this page into it.")).show(ui);
            }
            canvas(app, ui);
        });
    app.blank_page.open = open;
}

/// The page surface: a white sheet at the open document's page ratio (A4 while none is open),
/// taking the window's remaining room, with the drawn strokes on it.
fn canvas(app: &mut PdfCraftApp, ui: &mut egui::Ui) {
    let ratio = page_ratio(app).unwrap_or_else(|| egui::vec2(595.0, 842.0));
    let available = ui.available_size();
    let size = egui::vec2(available.x.max(80.0), (available.x * ratio.y / ratio.x).min(available.y).max(80.0));
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click_and_drag());
    let painter = ui.painter().clone();
    painter.rect_filled(rect, egui::CornerRadius::same(4), egui::Color32::WHITE);
    painter.rect_stroke(rect, egui::CornerRadius::same(4), egui::Stroke::new(1.0, egui::Color32::from_gray(120)), egui::StrokeKind::Inside);
    let at = |point: [f32; 2]| egui::pos2(rect.left() + point[0] * rect.width(), rect.top() + point[1] * rect.height());
    let ink = egui::Stroke::new(2.0, egui::Color32::from_rgb(0x1a, 0x3a, 0xa0));
    for stroke in &app.blank_page.strokes {
        if stroke.len() == 1 {
            painter.circle_filled(at(stroke[0]), 1.2, ink.color);
        } else if stroke.len() > 1 {
            let points: Vec<egui::Pos2> = stroke.iter().map(|&point| at(point)).collect();
            painter.add(egui::Shape::line(points, ink));
        }
    }
    if response.is_pointer_button_down_on() && rect.contains(response.interact_pointer_pos().unwrap_or(rect.min)) {
        let point = response
            .interact_pointer_pos()
            .map(|pos| [((pos.x - rect.left()) / rect.width()).clamp(0.0, 1.0), ((pos.y - rect.top()) / rect.height()).clamp(0.0, 1.0)]);
        if let Some(point) = point {
            if response.drag_started() {
                app.blank_page.strokes.push(vec![point]);
            } else if let Some(last) = app.blank_page.strokes.last_mut() {
                if last.last() != Some(&point) {
                    last.push(point);
                }
            } else {
                app.blank_page.strokes.push(vec![point]);
            }
        }
    }
}

/// The open document's current page size in points, whose ratio the sheet keeps.
fn page_ratio(app: &PdfCraftApp) -> Option<egui::Vec2> {
    let (index, id) = app.active_ids()?;
    let doc = app.session.get(id)?;
    let view = app.views.get(index)?;
    let page = doc.info.pages.get(view.current())?;
    Some(egui::vec2(page.width.max(1.0), page.height.max(1.0)))
}

/// Puts the sheet into the open document after its current page, as one undo step: the inserted
/// blank page, and — when anything was drawn — its ink strokes on it.
fn insert(app: &mut PdfCraftApp, ctx: &egui::Context) {
    let Some((index, id)) = app.active_ids() else { return };
    let Some(doc) = app.session.get(id) else { return };
    let current = app.views.get(index).map_or(0, |view| view.current());
    let Some(page) = doc.info.pages.get(current) else { return };
    let width = f64::from((page.crop[2] - page.crop[0]).abs().max(1.0));
    let height = f64::from((page.crop[3] - page.crop[1]).abs().max(1.0));
    let at = current + 1;
    let inserted = Edit::InsertBlankPage { at, width, height };
    let strokes = app.blank_page.user_strokes(page.crop.map(f64::from));
    if strokes.is_empty() {
        app.apply_edit(ctx, inserted);
        return;
    }
    let shape = pdfcraft_engine::Shape::Ink { strokes };
    let ink = Edit::AddAnnotation(pdfcraft_engine::NewAnnotation {
        page: at,
        style: pdfcraft_engine::Style::default_for(&shape),
        shape,
        contents: String::new(),
        author: app.comment_prefs.author.clone(),
    });
    app.apply_edit(ctx, Edit::Batch { label: tl!("Insert blank page").to_string(), edits: vec![inserted, ink] });
}
