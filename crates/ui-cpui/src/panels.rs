//! The side panel: pages, bookmarks, search, comments, form fields, layers, attachments,
//! signatures and properties.

use cpui::{Bitmap, Color, IconName, Ui};
use pdfcraft_render::{LayerItem, OutlineItem};

use crate::app::Shell;
use crate::chrome::command_icon;
use crate::render_cache::{Purpose, RasterKey};
use crate::text::{fill, tr};
use crate::{annotate, exchange, export, forms, marks, organize, protect, structure};

/// How wide a thumbnail is drawn, in logical pixels.
const THUMB_WIDTH: f32 = 128.0;
/// The height of a thumbnail row: the picture and its label.
const THUMB_ROW: f32 = 172.0;
/// How many pages of thumbnails are asked for around the top of the list.
const THUMB_WINDOW: usize = 24;

/// The panels the side panel can show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Panel {
    Pages,
    Bookmarks,
    Search,
    Comments,
    Fields,
    Layers,
    Attachments,
    Signatures,
    Properties,
}

impl Panel {
    pub const ALL: [Panel; 9] = [
        Panel::Pages,
        Panel::Bookmarks,
        Panel::Search,
        Panel::Comments,
        Panel::Fields,
        Panel::Layers,
        Panel::Attachments,
        Panel::Signatures,
        Panel::Properties,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Panel::Pages => "pages",
            Panel::Bookmarks => "bookmarks",
            Panel::Search => "search",
            Panel::Comments => "comments",
            Panel::Fields => "fields",
            Panel::Layers => "layers",
            Panel::Attachments => "attachments",
            Panel::Signatures => "signatures",
            Panel::Properties => "properties",
        }
    }

    pub fn from_name(name: &str) -> Option<Panel> {
        Panel::ALL.into_iter().find(|panel| panel.name() == name)
    }
}

/// The side panel and what it shows.
pub fn side_panel(shell: &mut Shell, ui: &mut Ui<'_>) {
    let Some(panel) = shell.panel else {
        shell.canvas.thumb_scale = None;
        if let Some(tab) = shell.active_tab() {
            tab.find.open = false;
        }
        return;
    };
    let width = shell.panel_width;
    let items = count(shell, panel);
    let mut close = false;
    ui.column().w(width).h_fill().bordered().children(|ui| {
        close = header(ui, panel, items.as_deref());
        ui.separator();
        if panel == Panel::Search {
            search(shell, ui);
        } else if !module_panel(shell, ui, panel) {
            match panel {
                Panel::Pages => pages(shell, ui),
                Panel::Layers => layers(shell, ui),
                Panel::Properties => properties(shell, ui),
                // Search is drawn above; the tool modules draw the other five.
                Panel::Search | Panel::Bookmarks | Panel::Comments | Panel::Fields | Panel::Attachments | Panel::Signatures => {}
            }
        }
    });
    if close {
        shell.panel = None;
        shell.settings_changed();
    }
}

/// The panel's header: its name, how many things it lists, and the button that hides it.
/// Returns whether that button was clicked.
fn header(ui: &mut Ui<'_>, panel: Panel, items: Option<&str>) -> bool {
    let mut close = false;
    ui.row().w_fill().px(12.0).py(8.0).gap(8.0).items_center().children(|ui| {
        ui.text(tr(title(panel))).font_semibold();
        if let Some(items) = items {
            ui.text(items).muted();
        }
        ui.spacer();
        close = ui.button("").icon(IconName::Close).icon_only().ghost().tooltip(tr("Hide the panel")).clicked();
    });
    close
}

/// The name the header shows for a panel.
fn title(panel: Panel) -> &'static str {
    match panel {
        Panel::Pages => "Pages",
        Panel::Bookmarks => "Bookmarks",
        Panel::Search => "Search",
        Panel::Comments => "Comments",
        Panel::Fields => "Fields",
        Panel::Layers => "Layers",
        Panel::Attachments => "Attachments",
        Panel::Signatures => "Signatures",
        Panel::Properties => "Properties",
    }
}

/// How many things the panel lists, for the panels whose count the document surely gives.
fn count(shell: &Shell, panel: Panel) -> Option<String> {
    let doc = shell.active_doc()?;
    let items = match panel {
        Panel::Pages => doc.info.pages.len(),
        Panel::Bookmarks => outline_count(&doc.info.outline),
        Panel::Comments => doc.info.annotations.len(),
        Panel::Fields => doc.form.len(),
        Panel::Attachments => doc.info.attachments.len(),
        Panel::Layers => doc.info.layers.len(),
        // The hits of a search are found as its text layers arrive, and the signatures and
        // properties panels count nothing.
        Panel::Search | Panel::Signatures | Panel::Properties => return None,
    };
    Some(items.to_string())
}

/// How many bookmarks an outline holds, at every depth.
fn outline_count(items: &[OutlineItem]) -> usize {
    items.iter().map(|item| 1 + outline_count(&item.children)).sum()
}

/// Lets the tool modules draw a panel; false when none of them has one for it.
fn module_panel(shell: &mut Shell, ui: &mut Ui<'_>, panel: Panel) -> bool {
    annotate::panel(shell, ui, panel)
        || organize::panel(shell, ui, panel)
        || structure::panel(shell, ui, panel)
        || forms::panel(shell, ui, panel)
        || exchange::panel(shell, ui, panel)
        || marks::panel(shell, ui, panel)
        || protect::panel(shell, ui, panel)
        || export::panel(shell, ui, panel)
}

/// The Pages panel: thumbnails, and the commands that work on the picked pages.
fn pages(shell: &mut Shell, ui: &mut Ui<'_>) {
    let Some(index) = shell.active else { return };
    // The buttons come first, while nothing else holds the shell.
    ui.flow().w_fill().px(6.0).py(4.0).gap(2.0).children(|ui| {
        command_icon(shell, ui, "page.rotate_ccw", IconName::RotateCcw);
        command_icon(shell, ui, "page.rotate", IconName::Refresh);
        command_icon(shell, ui, "page.duplicate", IconName::Copy);
        command_icon(shell, ui, "page.delete", IconName::Trash);
        command_icon(shell, ui, "page.extract", IconName::Download);
        ui.spacer();
    });
    ui.separator();

    let session = &shell.session;
    let Some(tab) = shell.tabs.get_mut(index) else { return };
    let Some(doc) = session.get(tab.id) else { return };
    let count = doc.info.pages.len();
    let scale = shell.canvas.scale_factor;
    let widest = doc.info.pages.iter().map(|info| info.width.max(info.height)).fold(1.0, f32::max);
    let thumb_scale = THUMB_WIDTH * scale / widest;
    let turns = tab.view.turns;
    let key_for = (thumb_scale.to_bits(), turns);
    if tab.thumbs_for != Some(key_for) {
        tab.thumbs.clear();
        tab.thumbs_for = Some(key_for);
    }
    shell.canvas.thumb_scale = Some(thumb_scale);

    let mut go = None;
    let list = ui.list(count).row_height(THUMB_ROW).fill().show(|ui, row| {
        let key = RasterKey::new(row, thumb_scale, turns, Purpose::Thumbnail);
        let bitmap = tab.thumbs.get(&row).cloned().or_else(|| {
            let raster = tab.cache.raster(&key)?;
            let bitmap = Bitmap::from_rgba(raster.width, raster.height, raster.rgba.clone())?;
            tab.thumbs.insert(row, bitmap.clone());
            Some(bitmap)
        });
        let current = tab.view.page == row;
        let picked = tab.picked.contains(&row);
        let theme = ui.theme();
        let background = if current { theme.selection } else { Color::hex(0x000000).alpha(0.0) };
        let (_, response) = ui.row().w_fill().h_fill().px(6.0).gap(6.0).items_center().bg(background).children_with_response(|ui| {
            let mut pick = picked;
            if ui.checkbox(&mut pick, "").response().clicked() {
                if pick {
                    tab.picked.insert(row);
                } else {
                    tab.picked.remove(&row);
                }
            }
            match &bitmap {
                Some(bitmap) => {
                    let (w, h) = bitmap.size();
                    let fit = (THUMB_WIDTH / w as f32).min((THUMB_ROW - 28.0) / h as f32);
                    ui.image(bitmap).size(w as f32 * fit, h as f32 * fit).response();
                }
                None => {
                    ui.text("\u{2026}").muted();
                }
            }
            let label = doc.info.pages.get(row).map_or_else(|| (row + 1).to_string(), |info| info.label.clone());
            ui.text(label).muted().tabular_nums(true);
        });
        if response.clicked() {
            go = Some(row);
        }
    });
    let (top, _) = ui.top_row(&list);
    shell.canvas.thumb_pages = (top, top + THUMB_WINDOW);
    if let Some(page) = go {
        shell.go_to_page(page);
    }
}

/// The Search panel: the query, its options, and the hits as the text layers arrive.
fn search(shell: &mut Shell, ui: &mut Ui<'_>) {
    let Some(tab) = shell.active_tab() else { return };
    tab.find.open = true;
    let mut query = tab.find.query.clone();
    let mut case = tab.find.case_sensitive;
    let mut whole = tab.find.whole_words;
    let mut step = None;
    ui.column().w_fill().p(6.0).gap(6.0).children(|ui| {
        let response = ui.text_input(&mut query).placeholder(tr("Find")).w_fill().response();
        if response.submitted() {
            step = Some(true);
        }
        ui.row().w_fill().gap(8.0).children(|ui| {
            ui.checkbox(&mut case, tr("Match case"));
            ui.checkbox(&mut whole, tr("Whole words"));
        });
        let hits = tab.find.hits.len();
        let count = tab.find.page_count_hint;
        ui.row().w_fill().gap(4.0).items_center().children(|ui| {
            if ui.button(tr("Previous")).small().ghost().disabled(hits == 0).clicked() {
                step = Some(false);
            }
            if ui.button(tr("Next")).small().ghost().disabled(hits == 0).clicked() {
                step = Some(true);
            }
            let done = if tab.find.complete(count) { "" } else { "\u{2026}" };
            ui.text(fill("{} found{}", &[&hits, &done])).muted();
        });
    });
    tab.find.set_query(&query);
    tab.find.set_case_sensitive(case);
    tab.find.set_whole_words(whole);
    let hits: Vec<(usize, String)> = tab
        .find
        .hits
        .iter()
        .enumerate()
        .map(|(index, hit)| {
            let snippet = tab.cache.text(hit.page).map(|text| text.text_of(hit.range.clone())).unwrap_or_default();
            let snippet: String = snippet.chars().take(48).collect();
            (index, fill("Page {}  {}", &[&(hit.page + 1), &snippet]))
        })
        .collect();
    let current = tab.find.current;
    let mut go = None;
    ui.list(hits.len()).row_height(24.0).fill().show(|ui, row| {
        let (index, label) = &hits[row];
        if ui.button(label).small().ghost().w_fill().disabled(*index == current).clicked() {
            go = Some(*index);
        }
    });
    if let Some(forward) = step {
        if let Some(page) = tab.find.step(forward) {
            shell.go_to_page(page);
        }
    } else if let Some(index) = go {
        tab.find.current = index;
        if let Some(hit) = tab.find.hits.get(index) {
            let page = hit.page;
            shell.go_to_page(page);
        }
    }
}

/// The Layers panel: the optional content groups, with what is shown.
fn layers(shell: &mut Shell, ui: &mut Ui<'_>) {
    let Some(doc) = shell.active_doc() else { return };
    let rows: Vec<(usize, String, bool)> = doc
        .info
        .layer_order
        .iter()
        .filter_map(|row| match &row.item {
            LayerItem::Layer(index) => doc.info.layers.get(*index).map(|layer| (row.depth, layer.name.clone(), layer.visible)),
            LayerItem::Label(label) => Some((row.depth, label.clone(), true)),
        })
        .collect();
    let layer_indices: Vec<Option<usize>> = doc
        .info
        .layer_order
        .iter()
        .map(|row| match row.item {
            LayerItem::Layer(index) => Some(index),
            LayerItem::Label(_) => None,
        })
        .collect();
    let mut changed: Option<(usize, bool)> = None;
    ui.list(rows.len()).row_height(26.0).fill().show(|ui, row| {
        let (depth, name, visible) = &rows[row];
        let indent = 8.0 + 14.0 * *depth as f32;
        let mut on = *visible;
        let is_layer = layer_indices.get(row).copied().flatten().is_some();
        if ui.checkbox(&mut on, name.clone()).ml(indent).disabled(!is_layer).response().changed()
            && let Some(Some(index)) = layer_indices.get(row)
        {
            changed = Some((*index, on));
        }
    });
    if let Some((index, visible)) = changed
        && let Some(id) = shell.active_id()
    {
        shell.session.set_layer_visible(id, index, visible);
    }
}

/// The Properties panel: what the document says about itself.
fn properties(shell: &mut Shell, ui: &mut Ui<'_>) {
    let Some(doc) = shell.active_doc() else { return };
    let info = &doc.info;
    let rows: Vec<(&str, String)> = vec![
        (tr("File"), doc.name.clone()),
        (tr("Title"), info.title.clone().unwrap_or_default()),
        (tr("Author"), info.author.clone().unwrap_or_default()),
        (tr("Subject"), info.subject.clone().unwrap_or_default()),
        (tr("Keywords"), info.keywords.clone().unwrap_or_default()),
        (tr("Creator"), info.creator.clone().unwrap_or_default()),
        (tr("Producer"), info.producer.clone().unwrap_or_default()),
        (tr("PDF version"), info.pdf_version.clone()),
        (tr("Pages"), info.pages.len().to_string()),
        (tr("Size"), crate::files::file_size(info.file_size)),
        (tr("Encrypted"), if info.encrypted { tr("Yes") } else { tr("No") }.to_string()),
        (tr("Tagged"), if info.tagged { tr("Yes") } else { tr("No") }.to_string()),
        (tr("Fonts"), info.fonts.len().to_string()),
    ];
    let editable = doc.editable() && doc.allows_modification();
    ui.scroll().fill().p(6.0).gap(4.0).children(|ui| {
        for (name, value) in rows {
            ui.row().w_fill().gap(6.0).children(|ui| {
                ui.text(name).muted().w(84.0);
                ui.text(value).truncate();
            });
        }
        if editable {
            ui.separator();
            if ui.button(tr("Edit\u{2026}")).small().ghost().clicked() {
                shell.ask("file.properties");
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use pdfcraft_render::DestView;

    fn item(title: &str, children: Vec<OutlineItem>) -> OutlineItem {
        OutlineItem {
            title: title.to_string(),
            page: Some(0),
            view: DestView::Top,
            action: None,
            children,
            open: true,
            color: None,
            italic: false,
            bold: false,
        }
    }

    #[test]
    fn the_bookmark_count_goes_through_every_depth() {
        let outline = vec![item("One", vec![item("One A", vec![item("One A 1", Vec::new())])]), item("Two", Vec::new())];
        assert_eq!(outline_count(&outline), 4);
        assert_eq!(outline_count(&[]), 0);
    }
}
