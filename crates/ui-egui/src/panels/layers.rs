//! The Layers panel: the default configuration's `/Order` tree with an eye column, and the panel
//! menu's rows.
// PLAN: assumed `super::right::PanelResult` (pdf-chrome-w13).

use craft::behavior::{ColumnKey, ColumnWidth, DisplayOrder, IconId, ItemSource, SelectionChange};
use craft::keymap::CommandRef;
use craft::ui::contract::{BodyCx, CollectionEvent, ColumnSpec, Entry, SelectMode, ShowCollection as _};
use craft::ui::list::{List, ListRow, RowInk, ToggleCell};
use craft::ui::menu::{Menu, PanelRow};
use craft::ui::runtime::env::Label;
use pdfcraft_render::{DocInfo, LayerItem};

use super::empty_state;
use super::right::PanelResult;
use crate::PdfCraftApp;

/// The eye column.
const EYE: ColumnKey = ColumnKey::new("eye");
/// The lock column.
const LOCK: ColumnKey = ColumnKey::new("lock");
/// The label column.
const NAME: ColumnKey = ColumnKey::new("name");
/// The deepest level of `/Order` shown indented; deeper rows stay at it.
const MAX_DEPTH: usize = 8;
/// The row menu's entries.
const MENU_PROPERTIES: u8 = 0;
const MENU_NEW: u8 = 1;

/// The `/Order` rows, keyed by their position in `info.layer_order`.
struct Order<'a>(&'a DocInfo);

impl Order<'_> {
    /// The layer (an index into `info.layers`) row `at` shows; `None` for a label.
    fn layer(&self, at: usize) -> Option<usize> {
        match self.0.layer_order.get(at).map(|r| &r.item) {
            Some(LayerItem::Layer(li)) => Some(*li),
            _ => None,
        }
    }

    fn visible(&self, at: usize) -> bool {
        self.layer(at).and_then(|li| self.0.layers.get(li)).is_some_and(|l| l.visible)
    }

    fn locked(&self, at: usize) -> bool {
        self.layer(at).and_then(|li| self.0.layers.get(li)).is_some_and(|l| l.locked)
    }
}

impl DisplayOrder<usize> for Order<'_> {
    fn len(&self) -> usize {
        self.0.layer_order.len()
    }

    fn key(&self, at: usize) -> usize {
        at
    }

    fn index_of(&self, key: &usize) -> Option<usize> {
        (*key < self.0.layer_order.len()).then_some(*key)
    }

    fn text(&self, at: usize) -> Option<std::borrow::Cow<'_, str>> {
        match self.0.layer_order.get(at).map(|r| &r.item)? {
            LayerItem::Layer(li) => self.0.layers.get(*li).map(|l| std::borrow::Cow::Borrowed(l.name.as_str())),
            LayerItem::Label(label) => Some(std::borrow::Cow::Borrowed(label.as_str())),
        }
    }
}

impl ItemSource<usize> for Order<'_> {
    fn toggled(&self, at: usize, column: &ColumnKey) -> bool {
        (*column == EYE && self.visible(at)) || (*column == LOCK && self.locked(at))
    }
}

/// Show the Layers panel for the active document. A layer's eye, or a click on its row, turns it on
/// or off unless it is locked; its lock column locks and unlocks it in the file; Enter, a double click
/// or the row's menu opens its properties. A label of `/Order` heads the rows under it and does nothing.
pub(crate) fn show(app: &mut PdfCraftApp, ui: &mut egui::Ui, cx: &mut BodyCx<'_>) -> PanelResult {
    let mut result = PanelResult::default();
    let Some((_, id)) = app.active_ids() else { return result };
    let Some(doc) = app.session.get(id) else { return result };
    let info = &doc.info;
    if info.layers.is_empty() {
        empty_state(ui, "layers", tl!("This document has no layers."));
        return result;
    }
    if info.layer_order.is_empty() {
        // ISO 32000-2 Table 99: only the groups /Order lists are presented.
        empty_state(ui, "layers", tl!("This document lists no layers to show."));
        return result;
    }
    let order = Order(info);
    let columns = vec![
        ColumnSpec::toggle(EYE, Label::Empty, craft::ui::contract::ToggleColumn::sweepable()).icon(IconId::new("eye")),
        ColumnSpec::new(NAME, Label::Empty, ColumnWidth::fill(1.0)),
        ColumnSpec::toggle(LOCK, Label::Empty, craft::ui::contract::ToggleColumn::default()).icon(IconId::new("lock")),
    ];
    let out = List::<usize>::new(tl!("Layers").to_string())
        .header(false)
        .tree(true)
        .natural_height(true)
        .select(SelectMode::Single)
        .columns(columns)
        .show_items(ui, &order, &mut |key, icx| {
            let Some(row) = info.layer_order.get(*key) else { return ListRow::new("") };
            let depth = row.depth.min(MAX_DEPTH);
            match &row.item {
                LayerItem::Label(label) => ListRow::new(label.clone()).section_heading().depth(depth).cells(icx.cells()).state(icx.row.clone()),
                LayerItem::Layer(li) => {
                    let Some(layer) = info.layers.get(*li) else { return ListRow::new("") };
                    let mut eye = ToggleCell::eye(EYE, layer.visible).always_visible().row_press();
                    if layer.locked {
                        eye = eye.tooltip(tl!("This layer is locked. Unlock it to show or hide it."));
                    }
                    let list_row = ListRow::new(layer.name.clone()).depth(depth).cells(icx.cells()).state(icx.row.clone()).toggle(eye).toggle(
                        ToggleCell::lock(LOCK, layer.locked).tooltip(if layer.locked { tl!("Unlock this layer") } else { tl!("Lock this layer") }),
                    );
                    if layer.visible { list_row } else { list_row.ink(RowInk::Dimmed) }
                }
            }
        });
    // The row the open context menu belongs to lives in the panel body's memory, not in egui's temp data.
    let menu_slot = cx.id.with("layer-menu-row");
    let mut opened = false;
    for event in &out.events {
        match event {
            CollectionEvent::Activate(key) => {
                if let Some(layer) = order.layer(*key) {
                    result.layer_properties = Some(layer);
                    opened = true;
                }
            }
            CollectionEvent::ContextMenu(request) => {
                *cx.memory.shown::<Option<usize>>(menu_slot) = Some(request.key);
            }
            CollectionEvent::LeadMoved { key, .. } => {
                if let Some(layer) = order.layer(*key) {
                    result.layer_lead = Some(layer);
                }
            }
            _ => {}
        }
    }
    // The eye reports a toggle, the lock column a lock. A click on the row's own area is a selection: it
    // flips what the eye shows. A locked layer is never flipped here, and a double click only opens it.
    let mut toggled = false;
    for event in &out.events {
        if let CollectionEvent::Toggle(edit) = event
            && let Some(cell) = edit.landed()
            && let Some(layer) = order.layer(cell.key)
        {
            toggled = true;
            if cell.column == LOCK {
                result.edit = info.layers.get(layer).map(|l| pdfcraft_engine::Edit::SetLayerProperties {
                    layers: vec![l.id],
                    edit: pdfcraft_engine::LayerEdit { locked: Some(cell.on), ..Default::default() },
                });
            } else if !order.locked(cell.key) {
                result.layer = Some((layer, cell.on));
            }
        }
    }
    if !toggled
        && !opened
        && let Some((layer, key, flip)) = selected_layer(&out.events, &order)
    {
        result.layer_lead = Some(layer);
        if flip && !order.locked(key) {
            result.layer = Some((layer, !order.visible(key)));
        }
    }
    let row: Option<usize> = *cx.memory.shown::<Option<usize>>(menu_slot);
    if let Some(layer) = row {
        let entries = [Entry::new(MENU_PROPERTIES, tl!("Layer Properties…").to_string()), Entry::new(MENU_NEW, tl!("New Layer…").to_string())];
        match Menu::context(tl!("Layer").to_string(), &out.response).pick(ui, &entries).picked {
            Some(MENU_PROPERTIES) => result.layer_properties = Some(layer),
            Some(MENU_NEW) => result.command = Some("layers.new"),
            _ => {}
        }
    }
    result
}

/// The layer a selection event picked, as (layer, row key, whether the pick flips its visibility). A pick made
/// together with a request for the row's context menu selects the row and leaves its visibility alone.
fn selected_layer<E>(events: &[CollectionEvent<usize, E>], order: &Order<'_>) -> Option<(usize, usize, bool)> {
    let menu = events.iter().any(|event| matches!(event, CollectionEvent::ContextMenu(_)));
    events.iter().rev().find_map(|event| {
        let CollectionEvent::Selection { change: SelectionChange::Set(keys), .. } = event else { return None };
        let key = *keys.last()?;
        Some((order.layer(key)?, key, !menu))
    })
}

/// The rows of the Layers panel's menu: New Layer, and with layers Layer Properties and Reset to Initial Visibility.
pub(crate) fn menu_rows(app: &PdfCraftApp) -> Vec<PanelRow> {
    let Some(doc) = app.active_ids().and_then(|(_, id)| app.session.get(id)) else { return Vec::new() };
    let mut rows = vec![PanelRow::Command(CommandRef::new("layers.new"))];
    if !doc.info.layers.is_empty() {
        rows.push(PanelRow::Command(CommandRef::new("layers.properties")));
        rows.push(PanelRow::Command(CommandRef::new("layers.reset_visibility")));
    }
    rows
}

#[cfg(test)]
mod tests {
    use craft::ui::contract::ContextMenuRequest;
    use pdfcraft_render::{Layer, LayerRow};

    use super::*;

    fn info() -> DocInfo {
        let mut info = DocInfo::default();
        info.layers.push(Layer { id: (1, 0), name: "A".into(), visible: true, initial: true, locked: false });
        info.layer_order.push(LayerRow { depth: 0, item: LayerItem::Layer(0) });
        info
    }

    fn selection() -> CollectionEvent<usize, ()> {
        CollectionEvent::Selection {
            change: SelectionChange::Set(vec![0]),
            by: craft::ui::contract::LeadSource::Pointer,
            mods: craft::keymap::Mods::NONE,
        }
    }

    #[test]
    fn a_plain_pick_flips_the_layer() {
        let info = info();
        assert_eq!(selected_layer(&[selection()], &Order(&info)), Some((0, 0, true)));
    }

    #[test]
    fn a_secondary_click_selects_without_flipping() {
        let info = info();
        let menu = CollectionEvent::ContextMenu(ContextMenuRequest::new(0, egui::Pos2::ZERO));
        assert_eq!(selected_layer(&[selection(), menu], &Order(&info)), Some((0, 0, false)));
    }
}
