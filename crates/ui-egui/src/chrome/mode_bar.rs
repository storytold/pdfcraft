//! The top slot: the menus, the mode strip, the document buttons and the command search.

use std::borrow::Cow;

use craft::behavior::{DisplayOrder, IconId, ItemSource, Proposal, SelectionChange};
use craft::keymap::CommandRef;
use craft::ui::buttons::{CommandSearch, IconButton};
use craft::ui::contract::{
    Bind, CollectionEvent, Gap, Pad, Props as _, SetPosition, Show as _, ShowCollection as _, ShowContainer as _, Sizing, measure_item,
};
use craft::ui::layout_components::Row;
use craft::ui::menu::HelpEntry;
use craft::ui::patterns::panels::CommandPalette;
use craft::ui::runtime::env::Env;
use craft::ui::tabs::{Tab, TabKind, TabStrip};

use pdfcraft_engine::catalog::{Availability, TOOL_GROUPS};

use crate::{Mode, PdfCraftApp};

/// The modes the strip offers. Read is a View command, not a tab.
const MODES: [(Mode, &str); 4] = [(Mode::AllTools, "All tools"), (Mode::Edit, "Edit"), (Mode::Convert, "Convert"), (Mode::Sign, "E-Sign")];
const DOCUMENT_BUTTONS: [(&str, &str); 3] = [("info", "file.properties"), ("save", "file.save"), ("printer", "print.dialog")];

fn search_button() -> IconButton<'static> {
    IconButton::command(IconId::new("search"), "view.palette").label(tl!("Find tools and commands"))
}

fn mode_bar_controls(ui: &mut egui::Ui, shown: Option<usize>) -> (bool, bool) {
    let env = Env::of(ui);
    let space = &env.tokens.space;
    let room = ui.available_width() - space.gap.item;
    let tabs = MODES.map(|(_, label)| Tab::new(tl!(label)).kind(TabKind::Text));
    let mut widths = [0.0; MODES.len()];
    for (index, mut tab) in tabs.into_iter().enumerate() {
        widths[index] = measure_item(ui, &mut tab, SetPosition::new(index), Proposal::Ideal).x;
    }
    let all_tabs = widths.iter().sum::<f32>();
    let selected_and_overflow = widths[shown.unwrap_or_default()] + env.tokens.size.bar.tab;
    let button_width = DOCUMENT_BUTTONS
        .into_iter()
        .map(|(icon, command)| IconButton::command(IconId::new(icon), command).measure_in(ui, Proposal::Ideal).x + space.gap.tight)
        .sum::<f32>();
    let compact_width = search_button().measure_in(ui, Proposal::Ideal).x;
    let document_buttons = room >= selected_and_overflow + compact_width + button_width;
    let search_width = CommandSearch::new("view.palette", tl!("Find tools and commands")).measure_in(ui, Proposal::Ideal).x;
    let compact_search = room < all_tabs + search_width + if document_buttons { button_width } else { 0.0 };
    (compact_search, document_buttons)
}

/// The mode labels, keyed by position.
struct ModeTabs;

impl DisplayOrder<usize> for ModeTabs {
    fn len(&self) -> usize {
        MODES.len()
    }

    fn key(&self, at: usize) -> usize {
        at
    }

    fn index_of(&self, key: &usize) -> Option<usize> {
        (*key < MODES.len()).then_some(*key)
    }

    fn text(&self, at: usize) -> Option<Cow<'_, str>> {
        MODES.get(at).map(|(_, label)| Cow::Borrowed(tl!(*label)))
    }
}

impl ItemSource<usize> for ModeTabs {}

/// Draw the menus, the mode strip and the buttons after it, then the command palette over them.
pub(super) fn show(app: &mut PdfCraftApp, ui: &mut egui::Ui, rect: egui::Rect) {
    let hidden = app.hidden_interface();
    let menus = app.native_menu.is_none() && !hidden.menubar;
    Row::new().pad(Pad::Control).gap(Gap::Item).show_at(ui, rect, |ui, _| {
        if menus {
            app.menu_bar_ui(ui);
        }
        if hidden.toolbar {
            return;
        }
        let shown = MODES.iter().position(|(mode, _)| *mode == app.mode);
        let (compact_search, document_buttons) = mode_bar_controls(ui, shown);
        // The strip fills the room left between the menu and the trailing command group.
        let strip = TabStrip::new(tl!("Modes")).kind(TabKind::Text).sizing(Sizing::FillWidth).natural_height(true);
        let strip = match shown {
            Some(at) => strip.shown(at),
            None => strip,
        };
        let out = strip.show_items(ui, &ModeTabs, &mut |key, _| Tab::new(tl!(MODES[*key % MODES.len()].1)));
        Row::new().gap(Gap::Tight).show(ui, |ui, _| {
            if compact_search {
                search_button().show(ui);
            } else {
                CommandSearch::new("view.palette", tl!("Find tools and commands")).show(ui);
            }
            if document_buttons {
                for (icon, command) in DOCUMENT_BUTTONS {
                    IconButton::command(IconId::new(icon), command).show(ui);
                }
            }
        });
        for event in out.response.events {
            if let CollectionEvent::Selection(SelectionChange::Set(keys)) = event
                && let Some((mode, _)) = keys.last().and_then(|at| MODES.get(*at))
            {
                app.switch_mode(ui.ctx(), *mode, true);
            }
        }
    });
    if app.palette_open {
        let ctx = ui.ctx().clone();
        let entries = palette_entries(app, &ctx);
        CommandPalette::new(tl!("Find tools and commands"), &entries, Bind::bound(&mut app.palette_open)).show(ui);
    }
}

/// What the palette searches: the menus' commands, each ready tool group, and the catalogue items
/// that are not commands of their own.
fn palette_entries(app: &PdfCraftApp, ctx: &egui::Context) -> Vec<HelpEntry> {
    let mut entries = app.menu_bar(ctx).help_entries(crate::menus::shell_target(ctx), &crate::menus::layout_options());
    for group in TOOL_GROUPS {
        if group.availability == Availability::Ready {
            let select = CommandRef::with_params("tool.group", serde_json::json!({ "group": group.id }));
            entries.push(HelpEntry::new(select, tl!(group.label)).with_path([tl!("Tool")]));
        }
        for section in group.sections {
            for item in section.items {
                if item.availability == Availability::Ready && pdfcraft_engine::commands::command(item.command).is_none() {
                    entries.push(HelpEntry::new(item.command, tl!(item.label)).with_path([tl!(group.label)]));
                }
            }
        }
    }
    entries
}
