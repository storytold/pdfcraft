//! The top slot: the menus, the mode strip, the document buttons and the command search.

use std::borrow::Cow;

use craft::behavior::{DisplayOrder, IconId, ItemSource, SelectionChange};
use craft::keymap::CommandRef;
use craft::ui::bars::{Bar, BarKind};
use craft::ui::buttons::{CommandSearch, IconButton};
use craft::ui::contract::{Bind, CollectionEvent, Pad, Props as _, Show as _, ShowCollection as _, ShowContainer as _};
use craft::ui::layout_components::Row;
use craft::ui::menu::{HelpEntry, SearchIndex, SearchWords, Synonyms};
use craft::ui::patterns::panels::CommandPalette;
use craft::ui::runtime::env::Env;
use craft::ui::tabs::{Tab, TabKind, TabStrip};

use pdfcraft_engine::catalog::{Availability, TOOL_GROUPS};

use crate::{Mode, PdfCraftApp};

/// The modes the strip offers. Read is a View command, not a tab.
const MODES: [(Mode, &str); 4] = [(Mode::AllTools, "All tools"), (Mode::Edit, "Edit"), (Mode::Convert, "Convert"), (Mode::Sign, "E-Sign")];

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
pub(super) fn show(app: &mut PdfCraftApp, ui: &mut egui::Ui) {
    let hidden = app.hidden_interface();
    let menus = app.native_menu.is_none() && !hidden.menubar;
    Row::new().fill().show(ui, |ui, _| {
        if menus {
            // The mode bar insets its controls by the control pad. Give the menu titles the same inset.
            Row::new().pad(Pad::Control).show(ui, |ui, _| app.menu_bar_ui(ui));
        }
        // Production replaces the search field with its icon when the field cannot keep its minimum width.
        let compact_search = ui.available_width() < 140.0 + 116.0;
        // Below room for the current mode, the search icon and the three document buttons, the buttons give way
        // (their commands stay in the menus and on their shortcuts) so the search never lands on the strip.
        let document_buttons = ui.available_width() >= 200.0;
        // A tab shows its tools panel. With the panel closed, no tab is selected, so the
        // framework can select the same workspace again by pointer, keyboard, or accessibility.
        let shown = MODES.iter().position(|(mode, _)| app.left_open() && *mode == app.mode);
        Bar::new(tl!("Modes"), BarKind::Tool)
            .trailing(|ui, _| {
                if hidden.toolbar {
                    return;
                }
                if compact_search {
                    IconButton::command(IconId::new("search"), "view.palette").label(tl!("Find tools and commands")).show(ui);
                } else {
                    CommandSearch::new("view.palette", tl!("Find tools and commands")).show(ui);
                }
                // Production puts the search first and the document buttons at the right edge.
                if document_buttons {
                    IconButton::command(IconId::new("info"), "file.properties").show(ui);
                    IconButton::command(IconId::new("save"), "file.save").show(ui);
                    IconButton::command(IconId::new("printer"), "print.dialog").show(ui);
                }
            })
            .show(ui, |ui, _| {
                if hidden.toolbar {
                    return;
                }
                // The bar lays its parts out along an unbounded row, so the strip takes its natural length (16.3).
                // With no menus before it the strip starts at the window edge: give it the panel inset.
                if !menus {
                    ui.add_space(Env::of(ui).tokens.space.pad.regular);
                }
                let strip = TabStrip::new(tl!("Modes")).kind(TabKind::Text).natural_height(true);
                let strip = match shown {
                    Some(at) => strip.shown(at),
                    None => strip,
                };
                let out = strip
                    .show_items(ui, &ModeTabs, &mut |key, _| Tab::new(tl!(MODES[*key % MODES.len()].1)).text_role(craft::theme::TypeRole::Label));
                for event in out.response.events {
                    if let CollectionEvent::Selection { change: SelectionChange::Set(keys), .. } = event
                        && let Some((mode, _)) = keys.last().and_then(|at| MODES.get(*at))
                    {
                        app.switch_mode(ui.ctx(), *mode, true);
                    }
                }
            });
    });
    if app.palette_open {
        let ctx = ui.ctx().clone();
        let entries = palette_entries(app, &ctx);
        let env = Env::of(ui);
        let view = env.view();
        let index = SearchIndex::new(&view, &entries, &Synonyms::of(&view.words::<SearchWords>()));
        CommandPalette::new(tl!("Find tools and commands"), &entries, &index, Bind::bound(&mut app.palette_open)).show(ui);
    }
}

/// Keep the menu and tool rows first, then include registry commands with no row of their own.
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
    // Menu entries carry paths and may take parameters (e.g. a particular recent file).
    // Keep those rows and fill in only the missing, unparameterized commands.
    let listed: std::collections::HashSet<_> = entries.iter().map(|entry| entry.command().key_text()).collect();
    let missing: Vec<_> = pdfcraft_engine::commands::COMMANDS.iter().filter(|spec| !listed.contains(spec.id)).collect();
    for spec in missing {
        let mut entry = HelpEntry::new(spec.id, crate::i18n::menu_label(spec.id, spec.label)).with_english(spec.label);
        if let Some(menu) = spec.menu {
            entry = entry.with_path([tl!(menu)]);
        }
        entries.push(entry);
    }
    entries
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn palette_lists_each_registry_command_once_alongside_recent_files() {
        let mut app = PdfCraftApp::for_unit_tests();
        app.recent.push(crate::RecentFile { name: "one.pdf".into(), path: "/nowhere/one.pdf".into(), pages: 1, size: 0 });
        let entries = palette_entries(&app, &egui::Context::default());
        for spec in pdfcraft_engine::commands::COMMANDS {
            let command = CommandRef::new(spec.id);
            assert_eq!(entries.iter().filter(|entry| entry.command() == &command).count(), 1, "{}", spec.id);
        }
        assert!(entries.iter().any(|entry| entry.command().id == "file.open_recent" && crate::menus::param_index(entry.command()) == Some(0)));
    }

    #[test]
    fn palette_finds_tools_by_name_without_a_menu_entry() {
        let app = PdfCraftApp::for_unit_tests();
        let entries = palette_entries(&app, &egui::Context::default());
        let synonyms = Synonyms::of(&craft_i18n::Words::english().set::<SearchWords>());
        let index = SearchIndex::for_host(&app.host, &entries, &synonyms);
        for (query, id) in [("callout", "comment.callout"), ("watermark", "edit.watermark")] {
            let matches = craft::ui::menu::rank(&index, query, &[], &|_| 0);
            assert!(matches.iter().any(|&i| entries[i].command().id == id), "{query} should find {id}");
        }
    }
}
