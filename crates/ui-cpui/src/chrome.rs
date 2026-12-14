//! The chrome around the page view: the two header rows, the tools pane, the notice above the
//! pages, the status bar and the empty state.

use cpui::{Color, IconName, Style, Ui};
use pdfcraft_engine::catalog::{self, Availability, TOOL_CATEGORIES};
use pdfcraft_engine::commands;

use crate::app::Shell;
use crate::files;
use crate::keys;
use crate::panels::Panel;
use crate::text::{fill, found, tr};

/// The menus the command registry fills, in order.
const MENUS: [&str; 5] = ["File", "Edit", "View", "Pages", "Help"];
/// How wide the tools pane is, in logical pixels.
const PANE_WIDTH: f32 = 248.0;
/// How wide the box that finds a tool is.
const FIND_WIDTH: f32 = 260.0;

/// A square button that runs a registry command, named by its tooltip.
pub(crate) fn command_icon(shell: &mut Shell, ui: &mut Ui<'_>, id: &'static str, icon: IconName) {
    let Some(spec) = commands::command(id) else { return };
    let enabled = commands::is_enabled(spec, &shell.session, shell.active_id());
    let tip = keys::label(spec).map_or_else(|| tr(spec.label).to_string(), |shortcut| fill("{}  ({})", &[&tr(spec.label), &shortcut]));
    if ui.button("").icon(icon).icon_only().ghost().small().disabled(!enabled).tooltip(tip).clicked() {
        shell.ask(id);
    }
}

/// A square button holding only an icon, with the label it stands for as its tooltip.
fn icon_button(ui: &mut Ui<'_>, icon: IconName, label: &str) -> bool {
    ui.button("").icon(icon).icon_only().ghost().tooltip(label.to_string()).clicked()
}

/// The first header row: the open documents, the way to open another, and the window's own
/// actions.
pub fn tab_bar(shell: &mut Shell, ui: &mut Ui<'_>) {
    let theme = ui.theme();
    ui.row().w_fill().px(8.0).py(4.0).gap(6.0).items_center().bg(theme.surface).children(|ui| {
        document_tabs(shell, ui);
        if ui.button(tr("Open")).icon(IconName::Plus).ghost().small().tooltip(tr("Open a document")).clicked() {
            shell.ask("file.open");
        }
        ui.spacer();
        appearance_menu(shell, ui);
        if icon_button(ui, IconName::Help, tr("Keyboard shortcuts and about")) {
            shell.ask("help.shortcuts");
        }
    });
    ui.separator();
}

/// The tabs of the open documents.
fn document_tabs(shell: &mut Shell, ui: &mut Ui<'_>) {
    if shell.tabs.is_empty() {
        return;
    }
    let tabs: Vec<(usize, String)> = shell
        .tabs
        .iter()
        .enumerate()
        .map(|(index, tab)| {
            let doc = shell.session.get(tab.id);
            let name = doc.map_or(tr("Document"), |doc| doc.name.as_str());
            let mark = if doc.is_some_and(|doc| doc.dirty) { " \u{25cf}" } else { "" };
            (index, format!("{name}{mark}"))
        })
        .collect();
    let mut current = shell.active.unwrap_or(0);
    let mut closed: Option<usize> = None;
    ui.tabs(&mut current, &tabs).closable(&mut closed);
    match closed {
        Some(index) => shell.request_close(index),
        None => shell.active = Some(current.min(shell.tabs.len().saturating_sub(1))),
    }
}

/// The gear: the appearance the window is drawn with.
fn appearance_menu(shell: &mut Shell, ui: &mut Ui<'_>) {
    let response = ui.button("").icon(IconName::Gear).icon_only().ghost().tooltip(tr("Appearance")).response();
    let mut chosen: Option<&str> = None;
    ui.dropdown_menu(&response).children(|ui| {
        for (value, label) in [("system", "Follow the system"), ("light", "Light"), ("dark", "Dark")] {
            if ui.menu_item(tr(label)).clicked() {
                chosen = Some(value);
            }
        }
    });
    if let Some(value) = chosen {
        shell.set_appearance(value);
    }
}

/// The second header row: the menus, the tool categories, the way to find a tool, and the few
/// actions that belong to the view.
pub fn nav_bar(shell: &mut Shell, ui: &mut Ui<'_>) {
    let theme = ui.theme();
    ui.row().w_fill().px(8.0).py(4.0).gap(8.0).items_center().bg(theme.surface).children(|ui| {
        menu_button(shell, ui);
        ui.vertical_separator();
        category_tabs(shell, ui);
        ui.spacer();
        find_box(shell, ui);
        view_actions(shell, ui);
    });
    ui.separator();
}

/// The menus, folded into one button.
fn menu_button(shell: &mut Shell, ui: &mut Ui<'_>) {
    let response = ui.button(tr("Menu")).icon(IconName::Menu).ghost().small().response();
    let recent = shell.settings.recent.clone();
    let mut chosen: Option<&'static str> = None;
    ui.dropdown_menu(&response).children(|ui| {
        for name in MENUS {
            let picked = ui.submenu(tr(name)).children(|ui| {
                let mut hit = None;
                let mut group = "";
                for spec in commands::menu(name) {
                    let next_group = spec.id.split('.').next().unwrap_or("");
                    if !group.is_empty() && next_group != group {
                        ui.menu_separator();
                    }
                    group = next_group;
                    if spec.id == "file.open_recent" {
                        for path in &recent {
                            if ui.menu_item(path).clicked() {
                                hit = Some("file.open_recent");
                            }
                        }
                        continue;
                    }
                    let enabled = commands::is_enabled(spec, &shell.session, shell.active_id());
                    if ui.menu_item(menu_label(spec, shell)).disabled(!enabled).clicked() {
                        hit = Some(spec.id);
                    }
                }
                hit
            });
            if let Some(Some(id)) = picked {
                chosen = Some(id);
            }
        }
    });
    if let Some(id) = chosen {
        shell.ask(id);
    }
}

/// The menu text of a command: its own name, or the edit it would take back.
fn menu_label(spec: &commands::CommandSpec, shell: &Shell) -> String {
    match commands::current_edit(spec, &shell.session, shell.active_id()) {
        Some((wording, label)) => fill(wording, &[&found(label.as_str())]),
        None => tr(spec.label).to_string(),
    }
}

/// The tab the tools pane shows: every category, or one of them.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ToolTab {
    All,
    One(usize),
}

/// The categories of the tool catalogue, as the row of tabs above the tools pane.
fn category_tabs(shell: &mut Shell, ui: &mut Ui<'_>) {
    let was = tab_of(shell.tool_tab);
    let mut chosen = Some(was);
    ui.toggle_group(&mut chosen).small().children(|group| {
        group.item(ToolTab::All, tr("All tools"));
        for (index, category) in TOOL_CATEGORIES.iter().enumerate() {
            group.item(ToolTab::One(index), tr(category.label));
        }
    });
    let picked = chosen.unwrap_or(was);
    if picked != was {
        shell.tool_tab = match picked {
            ToolTab::All => None,
            ToolTab::One(index) => Some(index),
        };
        shell.tools_pane = true;
        shell.tool_group = None;
    }
}

/// The tab a category index stands for.
fn tab_of(index: Option<usize>) -> ToolTab {
    index.map_or(ToolTab::All, ToolTab::One)
}

/// The colour the catalogue gives a group of tools.
fn tint(hue: [u8; 3]) -> Color {
    Color::hex((u32::from(hue[0]) << 16) | (u32::from(hue[1]) << 8) | u32::from(hue[2]))
}

/// The box that finds a tool by name.
fn find_box(shell: &mut Shell, ui: &mut Ui<'_>) {
    ui.text_input(&mut shell.tool_filter).placeholder(tr("Find a tool")).icon(IconName::Search).small().w(FIND_WIDTH).response();
}

/// The actions of the second row that belong to the page view.
fn view_actions(shell: &mut Shell, ui: &mut Ui<'_>) {
    let continuous = shell.active_tab().is_some_and(|tab| tab.view.layout != crate::Layout::Single);
    let (icon, label) = if continuous { (IconName::SingleColumn, "One page at a time") } else { (IconName::SplitView, "Scroll the pages") };
    if icon_button(ui, icon, tr(label)) {
        let layout = if continuous { crate::Layout::Single } else { crate::Layout::Continuous };
        shell.set_layout(layout);
    }
    if icon_button(ui, IconName::Search, tr("Find in the document")) {
        shell.ask("edit.find");
    }
    if icon_button(ui, IconName::Printer, tr("Print")) {
        shell.ask("print.dialog");
    }
}

/// The tools pane: the catalogue, one icon per group of tools.
pub fn tools_pane(shell: &mut Shell, ui: &mut Ui<'_>) {
    let theme = ui.theme();
    let mut close = false;
    ui.column().w(PANE_WIDTH).h_fill().bg(theme.surface).children(|ui| {
        ui.row().w_fill().px(12.0).py(8.0).gap(8.0).items_center().children(|ui| {
            ui.text(tr(current_tab_label(shell))).font_semibold();
            ui.spacer();
            if icon_button(ui, IconName::Close, tr("Hide the tools")) {
                close = true;
            }
        });
        ui.separator();
        ui.scroll().fill().p(8.0).gap(2.0).children(|ui| {
            for category in shown_categories(shell) {
                for id in category.groups {
                    tool_group(shell, ui, id);
                }
            }
        });
    });
    if close {
        shell.tools_pane = false;
        shell.settings_changed();
    }
}

/// The categories the pane lists: the chosen one, or all of them.
fn shown_categories(shell: &Shell) -> Vec<&'static pdfcraft_engine::catalog::ToolCategory> {
    match shell.tool_tab {
        Some(index) => TOOL_CATEGORIES.get(index).into_iter().collect(),
        None => TOOL_CATEGORIES.iter().collect(),
    }
}

/// The label of the tab the pane shows, for its heading.
fn current_tab_label(shell: &Shell) -> &'static str {
    match shell.tool_tab.and_then(|index| TOOL_CATEGORIES.get(index)) {
        Some(category) => category.label,
        None => "All tools",
    }
}

/// The groups this build leaves out of the tools pane: the AI assistant needs a model and a
/// provider, which this front end does not have.
const HIDDEN_GROUPS: [&str; 1] = ["ai"];

/// One group of tools: a row with its icon, and its commands once it is open.
fn tool_group(shell: &mut Shell, ui: &mut Ui<'_>, id: &'static str) {
    let Some(group) = catalog::group(id) else { return };
    if HIDDEN_GROUPS.contains(&group.id) || !matches_filter(shell, group.label) {
        return;
    }
    let open = shell.tool_group == Some(group.id);
    ui.row().w_fill().px(6.0).py(2.0).gap(10.0).items_center().justify_start().children(|ui| {
        ui.icon(icon_of(group.icon)).text_color(tint(group.hue));
        let response = ui.button(tr(group.label)).ghost().small().response();
        if response.clicked() {
            shell.tool_group = if open { None } else { Some(group.id) };
        }
        ui.spacer();
        ui.icon(if open { IconName::ChevronDown } else { IconName::ChevronRight });
    });
    if open {
        ui.column().w_fill().pl(28.0).gap(1.0).children(|ui| {
            for section in group.sections {
                for item in section.items {
                    let ready = matches!(item.availability, Availability::Ready);
                    let enabled =
                        ready && commands::command(item.command).is_some_and(|spec| commands::is_enabled(spec, &shell.session, shell.active_id()));
                    let tip = match item.availability {
                        Availability::Ready => item.command.to_string(),
                        Availability::Planned(when) => fill("Planned: {}", &[&when]),
                        Availability::Provider => tr("Needs an external provider").to_string(),
                    };
                    ui.row().w_fill().justify_start().children(|ui| {
                        if ui.button(tr(item.label)).small().ghost().disabled(!enabled).tooltip(tip).clicked() {
                            shell.ask(item.command);
                        }
                    });
                }
            }
        });
    }
}

/// Whether the search box lets a label through.
fn matches_filter(shell: &Shell, label: &'static str) -> bool {
    let filter = shell.tool_filter.trim().to_lowercase();
    filter.is_empty() || tr(label).to_lowercase().contains(&filter) || label.to_lowercase().contains(&filter)
}

/// The icon the catalogue names, as the set this toolkit draws has it.
fn icon_of(name: &str) -> IconName {
    match name {
        "file-plus-2" | "file-plus" => IconName::FilePlus,
        "layout_grid" | "layout-grid" => IconName::Table,
        "accessibility" => IconName::Eye,
        "badge-check" => IconName::Award,
        "braces" => IconName::Braces,
        "file-check" => IconName::Check,
        "file-down" => IconName::Download,
        "file-output" => IconName::UploadLine,
        "file-pen-line" => IconName::Edit,
        "file-search" => IconName::Search,
        "files" => IconName::Files,
        "git-compare" => IconName::Compare,
        "list-checks" => IconName::List,
        "message-square-text" => IconName::MessageSquare,
        "pen-line" => IconName::PenTool,
        "printer" => IconName::Printer,
        "rectangle" => IconName::Crop,
        "ruler" => IconName::Sigma,
        "scan-text" => IconName::Text,
        "shield-check" => IconName::ShieldCheck,
        "sparkles" => IconName::Sparkle,
        "stamp" => IconName::Tag,
        "text-cursor-input" => IconName::Type,
        _ => IconName::Wrench,
    }
}

/// The width the strip takes from the page view, card and margins.
const STRIP_WIDTH: f32 = 60.0;

/// The tools the strip offers, in the order it shows them: the tool, its icon and its name.
const STRIP: [(crate::canvas::Tool, IconName, &str); 9] = [
    (crate::canvas::Tool::Select, IconName::Mouse, "Select"),
    (crate::canvas::Tool::Hand, IconName::Move, "Hand"),
    (crate::canvas::Tool::Note, IconName::MessageSquare, "Note"),
    (crate::canvas::Tool::TextBox, IconName::Type, "Text box"),
    (crate::canvas::Tool::Highlight, IconName::Highlight, "Highlight"),
    (crate::canvas::Tool::Ink, IconName::PenTool, "Ink"),
    (crate::canvas::Tool::Arrow, IconName::ArrowUpRight, "Arrow"),
    (crate::canvas::Tool::Square, IconName::Stop, "Rectangle"),
    (crate::canvas::Tool::Redact, IconName::Eraser, "Redact"),
];

/// The strip of tools that sits over the left of the pages: the tool in hand, and the ones a
/// click reaches.
pub fn tool_strip(current: crate::canvas::Tool, ui: &mut Ui<'_>) -> Option<crate::canvas::Tool> {
    let theme = ui.theme();
    let mut picked = None;
    ui.column().w(STRIP_WIDTH).h_fill().justify_center().children(|ui| {
        ui.container(Style::column().w(44.0).py(8.0).gap(2.0).items_center()).bg_surface().rounded_lg().bordered().shadow_sm().children(|ui| {
            for (tool, icon, label) in STRIP {
                let chosen = tool == current;
                let style = Style::row().w(32.0).h(32.0).items_center().justify_center().rounded(theme.radius);
                let style = if chosen { style.bg(theme.selection) } else { style };
                let hit = ui.container(style).text_color(if chosen { theme.accent } else { theme.foreground }).children(|ui| {
                    let response = ui.button("").icon(icon).icon_only().ghost().tooltip(tr(label)).response();
                    response.clicked()
                });
                if hit {
                    picked = Some(tool);
                }
            }
        });
    });
    picked
}

/// The notice above the pages: what the document offers that the person may not expect.
pub fn notice(shell: &mut Shell, ui: &mut Ui<'_>) {
    if shell.notice_dismissed == shell.active_id() {
        return;
    }
    let Some(doc) = shell.active_doc() else { return };
    let fields = doc.form.len();
    if fields == 0 {
        return;
    }
    let theme = ui.theme();
    let mut dismiss = false;
    let mut show = false;
    ui.row().w_fill().px(12.0).py(6.0).gap(8.0).items_center().bg(theme.secondary).children(|ui| {
        ui.icon(IconName::Info);
        ui.text(fill("This document has {} interactive form fields.", &[&fields])).text_color(theme.secondary_foreground);
        ui.spacer();
        if ui.button(tr("Show the fields")).primary().small().clicked() {
            show = true;
        }
        if icon_button(ui, IconName::Close, tr("Dismiss")) {
            dismiss = true;
        }
    });
    if show {
        shell.show_panel(Panel::Fields);
    }
    if dismiss {
        shell.notice_dismissed = shell.active_id();
    }
}

/// The status bar: the last thing said, and the state of the view.
pub fn status_bar(shell: &mut Shell, ui: &mut Ui<'_>) {
    ui.separator();
    let (page, count, zoom, size) = match shell.active_doc() {
        Some(doc) => {
            let page = shell.active.and_then(|index| shell.tabs.get(index)).map_or(0, |tab| tab.view.page);
            let zoom = shell.active.and_then(|index| shell.tabs.get(index)).map_or(1.0, |tab| tab.view.zoom);
            (page, doc.info.pages.len(), zoom, files::file_size(doc.info.file_size))
        }
        None => (0, 0, 1.0, String::new()),
    };
    let status = shell.status.clone();
    let theme = ui.theme();
    ui.row().w_fill().px(12.0).py(3.0).gap(12.0).items_center().bg(theme.surface).children(|ui| {
        ui.text(status).muted().truncate();
        ui.spacer();
        if count > 0 {
            ui.text(fill("Page {} of {}", &[&(page + 1), &count])).muted().tabular_nums(true);
            ui.text(size).muted();
            ui.text(format!("{:.0}%", zoom * 100.0)).muted().tabular_nums(true);
        }
    });
}

/// What the window shows while no document is open.
pub fn empty_state(shell: &mut Shell, ui: &mut Ui<'_>) {
    let recent = shell.settings.recent.clone();
    ui.column().fill().items_center().justify_center().gap(8.0).p(24.0).children(|ui| {
        ui.container(Style::column().w(360.0).gap(10.0).p(24.0).items_center()).rounded_lg().bg_surface().bordered().shadow_sm().children(|ui| {
            ui.title("PdfCraft");
            ui.text(tr("Open a PDF, or drop one here.")).muted();
            if ui.button(tr("Open…")).icon(IconName::FolderOpen).primary().clicked() {
                shell.ask("file.open");
            }
            if ui.button(tr("New blank PDF")).icon(IconName::FilePlus).ghost().clicked() {
                shell.ask("create.blank");
            }
            if !recent.is_empty() {
                ui.text(tr("Recent")).muted().mt(12.0);
                for path in recent.iter().take(8) {
                    if ui.button(path).ghost().small().clicked() {
                        shell.open_path(path.into());
                    }
                }
            }
        });
    });
}
