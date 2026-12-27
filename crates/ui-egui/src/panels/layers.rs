//! The Layers panel: the default configuration's `/Order` tree with an eye column, and the panel
//! menu's rows.
// PLAN: assumed `super::right::PanelResult` (pdf-chrome-w13).

use craft::behavior::{ColumnKey, ColumnWidth, DisplayOrder, IconId, ItemSource, Selection, SelectionChange};
use craft::keymap::CommandRef;
use craft::ui::contract::{Bind, BodyCx, CollectionEvent, ColumnSpec, Entry, SelectMode, ShowCollection as _};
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
const MENU_DELETE_KEEP: u8 = 2;
const MENU_DELETE_CONTENT: u8 = 3;
const MENU_MERGE: u8 = 4;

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
/// or off unless it is locked; its lock column locks and unlocks it in the file; Enter, a double click or the row's
/// menu opens its properties, and a double click puts back what its first click flipped. A label of `/Order` heads
/// the rows under it and does nothing.
pub(crate) fn show(app: &mut PdfCraftApp, ui: &mut egui::Ui, _cx: &mut BodyCx<'_>) -> PanelResult {
    let mut result = PanelResult::default();
    let pick_id = ui.scope_id().with("layer-last-pick");
    let Some((_, id)) = app.active_ids() else { return result };
    let app_lead = app.layers_ui.lead;
    let lead = app.layers_ui.lead.filter(|(lead_doc, _)| *lead_doc == id).map(|(_, layer)| layer);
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
    // The highlight is the lead the panel menu acts on: a merge or delete that moves or clears the lead moves or
    // clears the highlight with it.
    let row = lead.and_then(|lead| lead_row(info, lead));
    let mut held = Selection::<usize>::new(row.into_iter().collect(), row, row);
    let out = List::<usize>::new(tl!("Layers").to_string())
        .header(false)
        .selection(Bind::bound(&mut held))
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
    forget_pick_when_the_lead_moved(ui, pick_id, app_lead);
    let mut opened = None;
    // A right or middle press picks the row it lands on, on the press frame, and its release can pick again on a
    // later one: the pick selects the row for its menu but is not a click, so it must not flip the layer.
    let other_button = ui.input(|i| {
        [egui::PointerButton::Secondary, egui::PointerButton::Middle].into_iter().any(|b| i.pointer.button_pressed(b) || i.pointer.button_released(b))
    });
    for event in &out.events {
        match event {
            CollectionEvent::Activate(key) => {
                if let Some(layer) = order.layer(*key) {
                    result.layer_properties = Some(layer);
                    opened = Some(layer);
                }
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
    // flips what the eye shows. A locked layer is never flipped here. The first click of a double click
    // picks the row like any click, so it flips; the second opens the properties and puts the layer back.
    let now = ui.input(|i| i.time);
    let flip_id = ui.scope_id().with("layer-first-click-flip");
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
                // The eye is a choice of its own, not the first click of a double click: nothing to put back.
                ui.data_mut(|d| d.remove::<Flip>(flip_id));
            }
        }
    }
    if !toggled
        && opened.is_none()
        && let Some((layer, key)) = selected_layer(&out.events, &order)
    {
        result.layer_lead = Some(layer);
        // A press on the row the last pick already chose (a second click, or a press that becomes a drag) keeps it.
        let picked = info.layers.get(layer).map(|l| (id, l.id));
        let again = picked.is_some() && repeat_pick(ui, pick_id, picked);
        if !other_button && !again && !order.locked(key) {
            result.layer = Some((layer, !order.visible(key)));
            ui.data_mut(|d| d.insert_temp(flip_id, Flip { layer, was: order.visible(key), at: now }));
        }
    }
    // Enter opens the properties as a double click does, but it follows no first click: a visibility just changed
    // from the eye or the keyboard stays.
    let from_keyboard = ui.input(|i| i.key_pressed(egui::Key::Enter));
    if let Some(layer) = opened
        && !from_keyboard
        && let Some(was) = restore_after_open(ui.data(|d| d.get_temp::<Flip>(flip_id)), layer, now)
    {
        result.layer = Some((layer, was));
        ui.data_mut(|d| d.remove::<Flip>(flip_id));
    }
    // The menu belongs to the row it was asked on, a layer (a label of `/Order` has none).
    if let Some(layer) = out.menu.as_ref().and_then(|request| order.layer(request.key)) {
        let entries = context_entries(doc);
        match Menu::context(tl!("Layer").to_string(), &out.response).pick(ui, &entries).picked {
            Some(MENU_PROPERTIES) => result.layer_properties = Some(layer),
            Some(MENU_NEW) => result.layer_new = true,
            Some(MENU_DELETE_KEEP) => result.layer_delete = Some((layer, false)),
            Some(MENU_DELETE_CONTENT) => result.layer_delete = Some((layer, true)),
            Some(MENU_MERGE) => result.layer_merge = Some(layer),
            _ => {}
        }
    }
    result
}

type Pick = Option<(pdfcraft_engine::DocId, (u32, u16))>;

/// Whether `picked` is the layer the last pick chose; remembers it as the last pick.
fn repeat_pick(ui: &egui::Ui, id: egui::Id, picked: Pick) -> bool {
    let before = ui.data(|d| d.get_temp::<Pick>(id)).flatten();
    ui.data_mut(|d| d.insert_temp(id, picked));
    before == picked
}

/// The last pick stands only while the lead is still on its layer: a lead that moved elsewhere (a merge, a delete, a
/// pick in another document) makes the next press on that layer a new pick.
fn forget_pick_when_the_lead_moved(ui: &egui::Ui, id: egui::Id, lead: Pick) {
    if ui.data(|d| d.get_temp::<Pick>(id)).flatten().is_some_and(|picked| Some(picked) != lead) {
        ui.data_mut(|d| d.remove::<Pick>(id));
    }
}

/// The row that shows the layer with object `id`.
fn lead_row(info: &DocInfo, id: (u32, u16)) -> Option<usize> {
    info.layer_order.iter().position(|r| matches!(r.item, LayerItem::Layer(li) if info.layers.get(li).is_some_and(|l| l.id == id)))
}

/// Why deleting or merging layers (`merge`) can't run on `doc` now, if it can't. The engine needs both the change and
/// the comment permission for either.
pub(crate) fn delete_merge_refusal(doc: &pdfcraft_engine::Document, merge: bool) -> Option<&'static str> {
    if !doc.allows_modification() || !doc.allows_annotation() {
        Some(tl!("This document does not allow changes."))
    } else if merge && doc.info.layers.len() < 2 {
        Some(tl!("Merging needs at least two layers."))
    } else if !merge && doc.info.layers.is_empty() {
        Some(tl!("This document has no layers."))
    } else {
        None
    }
}

/// The row menu: the properties and New Layer, then the commands that change what the file holds, which wait for a
/// document that allows changes and, to merge, for a second layer.
fn context_entries(doc: &pdfcraft_engine::Document) -> Vec<Entry<u8>> {
    let gated = |entry: Entry<u8>, merge: bool| match delete_merge_refusal(doc, merge) {
        Some(reason) => entry.enabled(false).disabled_reason(reason),
        None => entry,
    };
    vec![
        Entry::new(MENU_PROPERTIES, tl!("Layer Properties…").to_string()),
        Entry::new(MENU_NEW, tl!("New Layer…").to_string()),
        Entry::separator(),
        gated(Entry::new(MENU_DELETE_KEEP, tl!("Delete Layer, Keep Its Content").to_string()), false),
        gated(Entry::new(MENU_DELETE_CONTENT, tl!("Delete Layer and Its Content…").to_string()), false),
        gated(Entry::new(MENU_MERGE, tl!("Merge Layers…").to_string()), true),
    ]
}

/// A layer a row click just flipped, and whether it showed before.
#[derive(Clone, Copy)]
struct Flip {
    layer: usize,
    was: bool,
    at: f64,
}

/// Seconds after a row click within which opening the same layer's properties counts as the second click of a
/// double click, whose first click only picked the row.
const DOUBLE_CLICK_WINDOW: f64 = 1.0;

/// The visibility to put back when `layer`'s properties open at `now`: what it showed before the click that flipped
/// it, if that click was recent. Opening a layer's properties leaves the plan as it was.
fn restore_after_open(flip: Option<Flip>, layer: usize, now: f64) -> Option<bool> {
    let flip = flip.filter(|f| f.layer == layer && (0.0..=DOUBLE_CLICK_WINDOW).contains(&(now - f.at)))?;
    Some(flip.was)
}

/// The layer a selection event picked, as (layer, row key).
fn selected_layer<E>(events: &[CollectionEvent<usize, E>], order: &Order<'_>) -> Option<(usize, usize)> {
    events.iter().rev().find_map(|event| {
        let key = match event {
            CollectionEvent::Selection { change: SelectionChange::Set(keys), .. } => *keys.last()?,
            // The selection is bound to the lead the panel keeps, so a pick arrives as the press, not as a change.
            CollectionEvent::Picked { key, .. } => *key,
            _ => return None,
        };
        Some((order.layer(key)?, key))
    })
}

/// The rows of the Layers panel's menu: New Layer, and with layers Layer Properties and Reset to Initial Visibility.
pub(crate) fn menu_rows(app: &PdfCraftApp) -> Vec<PanelRow> {
    let Some(doc) = app.active_ids().and_then(|(_, id)| app.session.get(id)) else { return Vec::new() };
    let mut rows = vec![PanelRow::Command(CommandRef::new("layers.new"))];
    if !doc.info.layers.is_empty() {
        rows.push(PanelRow::Command(CommandRef::new("layers.properties")));
        rows.push(PanelRow::Command(CommandRef::new("layers.delete_keep")));
        rows.push(PanelRow::Command(CommandRef::new("layers.delete_content")));
        rows.push(PanelRow::Command(CommandRef::new("layers.merge")));
        rows.push(PanelRow::Command(CommandRef::new("layers.reset_visibility")));
    }
    rows
}

#[cfg(test)]
mod tests {
    use pdfcraft_render::{Layer, LayerRow};

    use super::*;

    fn info() -> DocInfo {
        let mut info = DocInfo::default();
        info.layers.push(Layer { id: (1, 0), name: "A".into(), visible: true, initial: true, locked: false });
        info.layer_order.push(LayerRow { depth: 0, item: LayerItem::Layer(0) });
        info
    }

    #[test]
    fn the_highlighted_row_is_the_layer_the_lead_names_by_object_id() {
        let mut info = info();
        info.layers.push(Layer { id: (7, 0), name: "B".into(), visible: true, initial: true, locked: false });
        info.layer_order.insert(0, LayerRow { depth: 0, item: LayerItem::Layer(1) });
        assert_eq!(lead_row(&info, (1, 0)), Some(1));
        assert_eq!(lead_row(&info, (7, 0)), Some(0));
        assert_eq!(lead_row(&info, (9, 0)), None, "a layer that is gone highlights nothing");
    }

    fn selection() -> CollectionEvent<usize, ()> {
        CollectionEvent::Selection {
            change: SelectionChange::Set(vec![0]),
            by: craft::ui::contract::LeadSource::Pointer,
            mods: craft::keymap::Mods::NONE,
        }
    }

    #[test]
    fn opening_a_layer_right_after_its_row_click_puts_its_visibility_back() {
        let flip = Some(Flip { layer: 2, was: true, at: 10.0 });
        assert_eq!(restore_after_open(flip, 2, 10.2), Some(true));
        assert_eq!(restore_after_open(Some(Flip { layer: 2, was: false, at: 10.0 }), 2, 10.2), Some(false));
    }

    #[test]
    fn a_late_or_other_layer_open_changes_nothing() {
        let flip = Some(Flip { layer: 2, was: true, at: 10.0 });
        assert_eq!(restore_after_open(flip, 3, 10.2), None);
        assert_eq!(restore_after_open(flip, 2, 12.0), None);
        assert_eq!(restore_after_open(None, 2, 10.2), None);
    }

    #[test]
    fn a_pick_stands_only_while_the_lead_is_still_on_its_layer() {
        let ctx = egui::Context::default();
        let id = egui::Id::new("pick");
        let a = Some((pdfcraft_engine::DocId(1), (1, 0)));
        let b = Some((pdfcraft_engine::DocId(1), (2, 0)));
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                assert!(!repeat_pick(ui, id, a), "the first pick is new");
                forget_pick_when_the_lead_moved(ui, id, a);
                assert!(repeat_pick(ui, id, a), "the lead is still on it");
                forget_pick_when_the_lead_moved(ui, id, b);
                assert!(!repeat_pick(ui, id, a), "the lead went to another layer, so a press on it is a new pick");
            });
        });
    }

    #[test]
    fn a_pick_names_its_layer_and_row() {
        let info = info();
        assert_eq!(selected_layer(&[selection()], &Order(&info)), Some((0, 0)));
    }
}
