//! The dock around the page: the Tools panel, the toolbar rail and the eleven side panels
//! ([`crate::RightPanel`]) as panels of one [`Workspace`], shown by a [`DockArea`].
//!
//! The workspace is the one record of which panels are open and where they sit. Settings written
//! by earlier versions (`side_panels`, `docking`) are read once by [`migrate`].

use std::collections::BTreeSet;
use std::sync::Arc;

#[cfg(not(target_arch = "wasm32"))]
use craft::automation::dock as dock_rpc;
use craft::behavior::dock::{
    Action, Column, DockEdge, DockError, DockPlacement, Floating, Group, Layout, Node, PanelPlace, PanelState, Permissions, SplitSize, Target,
    Workspace, node_at,
};
use craft::behavior::{Axis, DockSide, IconId};
use craft::keymap::CommandRef;
use craft::ui::buttons::IconButton;
use craft::ui::contract::{Bind, BodyCx, PlainData, Props as _, Show as _, SizeLimits};
use craft::ui::docking::{
    DockConfig, DockGrid, DockPanels, DockSizes, GroupAt, HidePanels, IconicMode, IconicSizes, PanelKey, PanelSpec, PanelSpecs,
};
use craft::ui::menu::PanelRow;
use craft::ui::patterns::dock::DockArea;
use craft::ui::primitives::IconSpec;
use craft::ui::runtime::env::Env;
use egui::Ui;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::dock_room::{HARD_FLOOR, dock_room, fit_columns};
use crate::{LeftPanel, Mode, PdfCraftApp, RightPanel};

/// Deepest split tree the old layout migration walks; the old renderer allowed far fewer.
const MAX_DEPTH: usize = 32;

/// A panel of the dock.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PanelId {
    /// The tool panels (All tools, a tool's options).
    Tools,
    /// The rail of panel buttons and page navigation.
    Toolbar,
    /// The page area: the document canvas, which no action closes or moves.
    Document,
    /// [`RightPanel::Comments`].
    Comments,
    /// [`RightPanel::Bookmarks`].
    Bookmarks,
    /// [`RightPanel::Pages`].
    Pages,
    /// [`RightPanel::Fields`].
    Fields,
    /// [`RightPanel::Layers`].
    Layers,
    /// [`RightPanel::Attachments`].
    Attachments,
    /// [`RightPanel::Signatures`].
    Signatures,
    /// [`RightPanel::Accessibility`].
    Accessibility,
    /// [`RightPanel::Tags`].
    Tags,
    /// [`RightPanel::Search`].
    Search,
    /// [`RightPanel::Compare`].
    Compare,
    /// [`RightPanel::Properties`].
    Properties,
}

/// The side panels, in the order the rail lists them.
const SIDE: [PanelId; 12] = [
    PanelId::Comments,
    PanelId::Bookmarks,
    PanelId::Pages,
    PanelId::Fields,
    PanelId::Layers,
    PanelId::Attachments,
    PanelId::Signatures,
    PanelId::Accessibility,
    PanelId::Tags,
    PanelId::Search,
    PanelId::Compare,
    PanelId::Properties,
];

impl PanelId {
    /// The name `ui.panel` and the panel's toggle command use.
    pub fn name(self) -> &'static str {
        match self {
            Self::Tools => "tools",
            Self::Toolbar => "toolbar",
            Self::Document => "document",
            Self::Comments => "comments",
            Self::Bookmarks => "bookmarks",
            Self::Pages => "pages",
            Self::Fields => "fields",
            Self::Layers => "layers",
            Self::Attachments => "attachments",
            Self::Signatures => "signatures",
            Self::Accessibility => "accessibility",
            Self::Tags => "tags",
            Self::Search => "search",
            Self::Compare => "compare",
            Self::Properties => "properties",
        }
    }

    /// The panel `name` names.
    pub fn parse(name: &str) -> Option<Self> {
        [Self::Tools, Self::Toolbar].into_iter().chain(SIDE).find(|panel| panel.name() == name)
    }

    /// The side panel this is, `None` for Tools and the toolbar.
    pub fn side(self) -> Option<RightPanel> {
        Some(match self {
            Self::Comments => RightPanel::Comments,
            Self::Bookmarks => RightPanel::Bookmarks,
            Self::Pages => RightPanel::Pages,
            Self::Fields => RightPanel::Fields,
            Self::Layers => RightPanel::Layers,
            Self::Attachments => RightPanel::Attachments,
            Self::Signatures => RightPanel::Signatures,
            Self::Accessibility => RightPanel::Accessibility,
            Self::Tags => RightPanel::Tags,
            Self::Search => RightPanel::Search,
            Self::Compare => RightPanel::Compare,
            Self::Properties => RightPanel::Properties,
            Self::Tools | Self::Toolbar | Self::Document => return None,
        })
    }
}

impl From<RightPanel> for PanelId {
    /// The panel of side panel `panel`.
    fn from(panel: RightPanel) -> Self {
        match panel {
            RightPanel::Comments => Self::Comments,
            RightPanel::Bookmarks => Self::Bookmarks,
            RightPanel::Pages => Self::Pages,
            RightPanel::Fields => Self::Fields,
            RightPanel::Layers => Self::Layers,
            RightPanel::Attachments => Self::Attachments,
            RightPanel::Signatures => Self::Signatures,
            RightPanel::Accessibility => Self::Accessibility,
            RightPanel::Tags => Self::Tags,
            RightPanel::Search => Self::Search,
            RightPanel::Compare => Self::Compare,
            RightPanel::Properties => Self::Properties,
        }
    }
}

impl From<LeftPanel> for PanelId {
    /// Every left panel is a view of the Tools panel.
    fn from(_: LeftPanel) -> Self {
        Self::Tools
    }
}

/// What may happen to `panel`. Tools and the toolbar never collapse to icons and never share their column; the page
/// area is protected; every other panel may close.
fn permissions(panel: &PanelId) -> Permissions {
    match panel {
        PanelId::Document => Permissions::PROTECTED,
        PanelId::Tools | PanelId::Toolbar => Permissions::ALL.collapses(false).shares_column(false),
        _ => Permissions::ALL,
    }
}

/// The edge of the rail's dock; the rail is on the start or the end side, never above or below.
fn rail_edge(side: DockSide) -> DockEdge {
    if side == DockSide::Start { DockEdge::Start } else { DockEdge::End }
}

/// Share of the window the start dock takes.
const START_SHARE: f32 = 0.2;
/// Share of the rest the page area takes beside the end dock.
const PAGE_SHARE: f32 = 0.8;

/// The Tools pane's default width: production's 272 points at every window width (the framework's Format text row keeps the
/// size field readable in it).
pub(crate) const TOOLS_WIDTH: f32 = 272.0;
/// How far past the Tools pane the floating toolbar starts. Production's quick bar stood 14 points into a narrow margin
/// and was 46 points wide, so its page-side edge was 60 points into the page area (which starts 3 points past the pane,
/// after the splitter); the rail is 52 points wide, so it starts 10 points past the pane to end just inside that edge
/// and leave the page's margin beyond it to the page.
const TOOLBAR_INSET: f32 = 10.0;

/// The arrangement of a new install: Tools at the start edge, the side-panel rail at the window edge,
/// and the toolbar floating at the start of the page area. The side panels form one collapsed group.
pub fn default_workspace(rail_side: DockSide) -> Workspace<PanelId> {
    let single = |panel| Column::new(vec![Group::new(vec![panel], 0)]);
    // The rail is one tool column wide: its column keeps the toolbar's grid, never the theme's column width.
    // The Tools pane opens at production's width (272 points, the old `TOOLS_WIDTH`), not the theme's column width.
    let (tools, toolbar) = (single(PanelId::Tools).with_width(TOOLS_WIDTH), single(PanelId::Toolbar).with_steps(1));
    let side = Column::new(vec![Group::new(SIDE.to_vec(), 0)]).with_iconic(true);
    let (start, end) = if rail_edge(rail_side) == DockEdge::Start { (vec![side, tools], Vec::new()) } else { (vec![tools], vec![side]) };
    let page = Node::split(Axis::X, SplitSize::Ratio(PAGE_SHARE), Node::tabs(vec![PanelId::Document], 0), Node::dock(DockEdge::End, end));
    let root = Node::split(Axis::X, SplitSize::Ratio(START_SHARE), Node::dock(DockEdge::Start, start), page);
    let rect = egui::Rect::from_min_size(egui::pos2(TOOLS_WIDTH + TOOLBAR_INSET, 14.0), egui::vec2(48.0, 400.0));
    let floating = Floating::new(1, toolbar, rect);
    Workspace::new(Layout::new(Some(root), vec![floating]))
}

/// Adds the panels a restored workspace has never seen, at their default places, and keeps the rest as the user left it.
pub(crate) fn fit_restored(workspace: &mut Workspace<PanelId>, rail_side: DockSide) {
    let active = active_side_tab(workspace);
    workspace.reconcile(|_| true, permissions, &default_workspace(rail_side));
    if let Some(panel) = active.filter(|panel| active_side_tab(workspace).as_ref() != Some(panel)) {
        // Activating expands a minimized group, so its minimized state is put back afterwards.
        let minimized = group_minimized(workspace, &panel);
        drop(workspace.apply(Action::activate(panel), false, permissions));
        if minimized {
            drop(workspace.apply(Action::set_minimized(panel, true), false, permissions));
        }
    }
}

/// Whether `panel`'s group is minimized to its tab strip.
fn group_minimized(workspace: &Workspace<PanelId>, panel: &PanelId) -> bool {
    let layout = workspace.layout();
    layout.place(panel).and_then(|place| layout.group(&place).map(|group| group.minimized)).unwrap_or(false)
}

/// The side panel whose tab is selected in the side group, open or collapsed to icons.
fn active_side_tab(workspace: &Workspace<PanelId>) -> Option<PanelId> {
    let layout = workspace.layout();
    SIDE.into_iter()
        .find_map(|panel| layout.place(&panel).and_then(|place| layout.group(&place)?.active_panel().cloned()).filter(|active| SIDE.contains(active)))
}

/// The floating quick toolbar sits in the left margin of the page area, as production's does. The page area starts where
/// the Tools pane ends, so the toolbar moves by the pane's width when the pane closes and opens, and stays clear of the
/// page text. A toolbar the user has dragged elsewhere (not in the strip the pane's edge defines) stays where it is.
fn keep_toolbar_in_the_margin(app: &mut PdfCraftApp) {
    let open = app.dock.layout().contains(&PanelId::Tools);
    // Only a pane at the start edge moves the page area's left edge; a closed pane is no longer in the layout, so the
    // edge it had while open is remembered.
    if open {
        app.toolbar_tools_at_start = edge_of(&app.dock, PanelId::Tools) == Some(DockEdge::Start);
    }
    if open == app.toolbar_tools_open {
        return;
    }
    app.toolbar_tools_open = open;
    if !app.toolbar_tools_at_start {
        return;
    }
    let Some(rect) = toolbar_rect(&app.dock) else { return };
    let x = rect.min.x;
    let target = if open {
        (x < app.default_tools_width).then_some(x + app.default_tools_width)
    } else {
        (x >= app.default_tools_width).then_some((x - app.default_tools_width).max(0.0))
    };
    if let Some(x) = target.filter(|x| x.is_finite()) {
        move_toolbar(app, rect.translate(egui::vec2(x - rect.min.x, 0.0)));
    }
}

/// The floating toolbar also follows the page area's left edge when something besides the Tools pane moves it: the rail,
/// and the panel open beside it, while the rail is on the start side (#9348). It keeps the offset from that edge it had
/// when it last sat beside it, so when the Tools pane's own rule above has already moved it this pass, only the rest of
/// the way is left, and an edge that creeps by less than a point a pass (a divider drag) adds up until it moves it.
/// `columns` are where the pass placed the dock's columns, and `area` the dock's rect, `None` on a pass the dock
/// reported nothing; the dock reports them after the pass, so the toolbar moves on the next one. A toolbar the user has
/// dragged further into the page stays where it is, and so does one something else placed since the last pass
/// (`forget_a_placed_toolbar`). Like the rules above, this one is for a left-to-right layout: a mirrored (`rtl`) one
/// leaves the toolbar alone.
fn keep_toolbar_beside_the_page_edge(app: &mut PdfCraftApp, columns: &[(PanelId, egui::Rect)], area: Option<egui::Rect>, rtl: bool) -> bool {
    let Some(area) = area else { return false };
    let Some(rect) = toolbar_rect(&app.dock).filter(|_| !rtl) else {
        app.toolbar_margin = None;
        return false;
    };
    let edge = columns
        .iter()
        .filter(|(panel, _)| edge_of(&app.dock, *panel) == Some(DockEdge::Start))
        .map(|(_, column)| column.right())
        .fold(area.left(), f32::max);
    let Some((before, placed)) = app.toolbar_margin else {
        app.toolbar_margin = Some((edge, rect.left()));
        return false;
    };
    let moved = edge - before;
    if moved.abs() < 1.0 || !moved.is_finite() {
        if (rect.left() - placed).abs() >= 0.5 {
            app.toolbar_margin = Some((edge, rect.left()));
        }
        return false;
    }
    let beside = placed >= before - 1.0 && placed < before + rect.width();
    // A toolbar dragged further into the page than one toolbar width stays put while the edge is still left of it, but one
    // the moving edge has passed would end up over the pane: it goes just past the new edge, as `settle_a_restored_toolbar` does.
    let passed = placed >= before - 1.0 && placed < edge && rect.left() < edge;
    let target = if beside {
        placed + moved
    } else if passed {
        edge + TOOLBAR_INSET
    } else {
        rect.left()
    };
    app.toolbar_margin = Some((edge, target));
    if (target - rect.left()).abs() < 0.5 {
        return false;
    }
    move_toolbar(app, rect.translate(egui::vec2(target - rect.left(), 0.0)));
    true
}

/// The first pass that measures the page edge a document's panels set, after the app starts or the settings restore the
/// layout (`toolbar_restored`), puts a floating toolbar that starts left of that edge, over the Tools pane, the rail or
/// the panel beside it, just past the edge instead. The toolbar follows the edge while Home, Read mode or full screen
/// hides those panels, and settings saved then hold that position, which a restart would otherwise show over the pane
/// (#9348). A toolbar at or past the edge stays where it is. Returns whether it moved the toolbar.
fn settle_a_restored_toolbar(app: &mut PdfCraftApp) -> bool {
    let (Some((edge, _)), Some(rect)) = (app.toolbar_margin, toolbar_rect(&app.dock)) else { return false };
    if !edge.is_finite() || rect.left() >= edge - 0.5 {
        return false;
    }
    move_toolbar(app, rect.translate(egui::vec2(edge + TOOLBAR_INSET - rect.left(), 0.0)));
    app.toolbar_margin = toolbar_rect(&app.dock).map(|rect| (edge, rect.left()));
    true
}

/// Forgets the page edge the floating toolbar keeps to when the toolbar is no longer where the last dock pass left
/// it: since then a drag, an automation request, a reset or restored settings placed it, and it stays where it was
/// put, even when the same change also moved the page edge. The next pass measures the edge afresh. Call it at the
/// start of the pass, before the Tools pane's rules move the toolbar.
fn forget_a_placed_toolbar(app: &mut PdfCraftApp) {
    let Some((_, placed)) = app.toolbar_margin else { return };
    if toolbar_rect(&app.dock).is_none_or(|rect| (rect.left() - placed).abs() >= 0.5) {
        app.toolbar_margin = None;
    }
}

/// Puts the floating toolbar `TOOLBAR_INSET` past the page area's left edge as the dock placed it this pass, once the
/// dock is reset. `default_workspace` places it by the Tools pane's width alone, and the rail on the start side moves the
/// pane, and the page area's edge, one rail width further (#9386). `columns` are where the pass placed the dock's
/// columns, and `area` the dock's rect, `None` on a pass the dock reported nothing. A right-to-left language mirrors the
/// dock (`rtl`), which puts the start edge on the right: the toolbar then stays where `default_workspace` put it, as
/// `keep_toolbar_in_the_margin` and `fit_tools_to_window` also assume left to right. Returns whether the toolbar moved.
fn place_toolbar_by_the_page(app: &mut PdfCraftApp, columns: &[(PanelId, egui::Rect)], area: Option<egui::Rect>, rtl: bool) -> bool {
    let Some(area) = area else { return false };
    app.place_toolbar = false;
    let Some(rect) = toolbar_rect(&app.dock).filter(|_| !rtl) else { return false };
    let edge = columns
        .iter()
        .filter(|(panel, _)| edge_of(&app.dock, *panel) == Some(DockEdge::Start))
        .map(|(_, column)| column.right())
        .fold(area.left(), f32::max);
    let shift = edge + TOOLBAR_INSET - rect.left();
    if shift.abs() < 0.5 || !shift.is_finite() {
        return false;
    }
    move_toolbar(app, rect.translate(egui::vec2(shift, 0.0)));
    true
}

/// Drops a reset's pending toolbar placement once the user's dock gestures or an automation dock method moved the
/// toolbar from `before`, its rect when they began: a toolbar put somewhere while the placement waits (for the window
/// controls to come back, say) stays where it was put.
fn keep_a_placed_toolbar(app: &mut PdfCraftApp, before: Option<egui::Rect>) {
    if app.place_toolbar && toolbar_rect(&app.dock).map(|rect| rect.min) != before.map(|rect| rect.min) {
        app.place_toolbar = false;
    }
}

/// The floating toolbar's window rect, `None` when the toolbar is docked or closed.
fn toolbar_rect(workspace: &Workspace<PanelId>) -> Option<egui::Rect> {
    workspace.layout().floating.iter().find(|window| window.contains(&PanelId::Toolbar)).map(|window| window.rect)
}

/// Moves the floating toolbar's window to `rect`. A refused move (a locked layout) leaves it where it is.
fn move_toolbar(app: &mut PdfCraftApp, rect: egui::Rect) {
    drop(Arc::make_mut(&mut app.dock).apply(Action::move_floating(PanelId::Toolbar, rect), false, permissions));
}

/// Older workspaces stored a width in points. Fit it to whole toolbar cells, including the one-cell minimum.
fn restore_toolbar_steps(app: &mut PdfCraftApp, ui: &Ui) {
    let layout = app.dock.layout();
    let Some(place) = layout.place(&PanelId::Toolbar) else { return };
    let Some(column) = layout.column(&place).filter(|column| column.steps.is_none()) else { return };
    let width = match place {
        PanelPlace::Floating { window, .. } => layout.floating.get(window).map(|window| window.rect.width()),
        _ => column.width,
    };
    let grid = DockGrid::rail(crate::hotbar::rail_cells(app)).resolved(&DockSizes::of_scope(ui));
    let steps = grid.steps_within(width.unwrap_or_default());
    drop(Arc::make_mut(&mut app.dock).apply(Action::set_column_steps(PanelId::Toolbar, steps), false, permissions));
}

/// Home fits the localized tool list. An open document also needs room for the editing controls
/// that share this dock, so switching tools keeps both the controls and the page in place.
fn fit_tools_to_window(app: &mut PdfCraftApp, ui: &Ui) {
    let list_width = super::tools::all_tools_width(ui, app.all_tools_expanded);
    let width = if app.active.is_some() { list_width.max(TOOLS_WIDTH) } else { list_width };
    let previous = app.default_tools_width;
    if (width - previous).abs() < 1.0 {
        return;
    }
    let Some(edge) = edge_of(&app.dock, PanelId::Tools) else { return };
    let column_width = dock_columns(&app.dock, edge).iter().find(|col| col.panels().any(|p| *p == PanelId::Tools)).and_then(|col| col.width);
    if column_width.is_some_and(|current| (current - width).abs() < 1.0) {
        app.default_tools_width = width;
        return;
    }
    if column_width.is_some_and(|current| (current - previous).abs() >= 1.0) {
        return;
    }
    if Arc::make_mut(&mut app.dock).apply(Action::resize_column(PanelId::Tools, width), false, permissions).is_ok() {
        app.default_tools_width = width;
        if app.toolbar_tools_open
            && edge == DockEdge::Start
            && let Some(rect) = toolbar_rect(&app.dock)
            && (rect.left() - previous - TOOLBAR_INSET).abs() <= 1.0
        {
            move_toolbar(app, rect.translate(egui::vec2(width - previous, 0.0)));
        }
    }
}

/// The window edge whose dock holds `panel`, `None` when it is closed or floating.
fn edge_of(workspace: &Workspace<PanelId>, panel: PanelId) -> Option<DockEdge> {
    let mut pending: Vec<(&Node<PanelId>, usize)> = workspace.layout().root.iter().map(|node| (node, 0)).collect();
    while let Some((node, depth)) = pending.pop() {
        if depth > MAX_DEPTH {
            continue;
        }
        match node {
            Node::Split { first, second, .. } => {
                pending.push((&**first, depth + 1));
                pending.push((&**second, depth + 1));
            }
            Node::Dock { side, columns, .. } if columns.iter().any(|column| column.panels().any(|p| *p == panel)) => {
                return Some(*side);
            }
            _ => {}
        }
    }
    None
}

/// The columns of the dock at `edge`, from the window edge inward; empty when there is no such dock.
fn dock_columns(workspace: &Workspace<PanelId>, edge: DockEdge) -> &[Column<PanelId>] {
    let mut pending: Vec<(&Node<PanelId>, usize)> = workspace.layout().root.iter().map(|node| (node, 0)).collect();
    while let Some((node, depth)) = pending.pop() {
        if depth > MAX_DEPTH {
            continue;
        }
        match node {
            Node::Split { first, second, .. } => {
                pending.push((&**first, depth + 1));
                pending.push((&**second, depth + 1));
            }
            Node::Dock { side, columns, .. } if *side == edge => return columns,
            _ => {}
        }
    }
    &[]
}

/// Where a column moved to the `edge` dock goes: a dock holding columns takes it as a new column of its own (a new
/// dock is refused there), inward of the rail as in the default arrangement, else at the window edge.
fn edge_target(workspace: &Workspace<PanelId>, edge: DockEdge) -> Target<PanelId> {
    let columns = dock_columns(workspace, edge);
    if columns.iter().any(|column| column.panels().any(|p| *p == PanelId::Toolbar)) {
        return Target::at(PanelId::Toolbar, DockPlacement::column(true));
    }
    match columns.first().and_then(|column| column.panels().next()) {
        Some(outer) => Target::at(*outer, DockPlacement::column(false)),
        None => Target::new_dock(edge),
    }
}

fn edge_name(edge: Option<DockEdge>) -> &'static str {
    if edge == Some(DockEdge::End) { "right" } else { "left" }
}

/// The side panel that is open, if any: the front tab of the side panels' expanded column. Collapsed to its icons,
/// the column shows none.
fn open_side(workspace: &Workspace<PanelId>) -> Option<PanelId> {
    SIDE.into_iter().find(|panel| workspace.layout().panel_state(panel) == PanelState::Front)
}

/// The label of a side panel, which its icon in the collapsed column and its tab share: production's rail button name.
fn side_label(panel: RightPanel) -> String {
    let title = match panel {
        RightPanel::Comments => "Comments",
        RightPanel::Bookmarks => "Bookmarks",
        RightPanel::Pages => "Page thumbnails",
        RightPanel::Fields => "Form fields",
        RightPanel::Layers => "Layers",
        RightPanel::Attachments => "Attachments",
        RightPanel::Signatures => "Signatures",
        RightPanel::Accessibility => "Accessibility Checker",
        RightPanel::Tags => "Tags",
        RightPanel::Search => "Search",
        RightPanel::Compare => "Compare",
        RightPanel::Properties => "Properties",
    };
    crate::i18n::t(title).to_owned()
}

/// The icon of a side panel's cell in its collapsed column, production's rail icon.
fn side_icon(panel: RightPanel) -> &'static str {
    match panel {
        RightPanel::Comments => "message-square-text",
        RightPanel::Bookmarks => "bookmark",
        RightPanel::Pages => "files",
        RightPanel::Fields => "text-cursor-input",
        RightPanel::Layers => "layers",
        RightPanel::Attachments => "paperclip",
        RightPanel::Signatures => "signature",
        RightPanel::Accessibility => "accessibility",
        RightPanel::Tags => "tag",
        RightPanel::Search => "search",
        RightPanel::Compare => "git-compare",
        RightPanel::Properties => "info",
    }
}

/// What the dock reads of the panels: the app state their specs show, read from the app before each pass
/// ([`DockSpecs::of`]) and written to the app's [`Tracked`] only when it changed, so an idle pass reads no spec.
#[derive(Clone, Debug, Default, PartialEq, PlainData)]
pub(crate) struct DockSpecs {
    /// The side panels' labels, in [`SIDE`]'s order.
    side_labels: Vec<String>,
    /// The layer entries presented by the document's default configuration.
    listed_layers: Option<usize>,
    /// The Comments panel's comment count, with a document open.
    comments: Option<usize>,
    /// Document totals shown alongside their inspector titles.
    pages: Option<usize>,
    attachments: Option<usize>,
    signed: Option<usize>,
    /// The Tools panel's heading: the tool's name, All tools or Calculation order.
    tools_title: String,
    /// Whether the Tools panel shows its footer bar.
    tools_footer: bool,
    /// The toolbar's title.
    toolbar_title: String,
    /// The number of cells of the toolbar's rail.
    toolbar_cells: usize,
    /// Maximum body height for a toolbar docked across the page. The dock adds its strip allowance.
    toolbar_body_height: Option<f32>,
    /// The page area's title.
    document_title: String,
    /// The least widths the page area and each panel keep in the window ([`dock_room`]).
    page_min_width: f32,
    panel_min_width: f32,
    /// The widest a panel's column may draw when the open columns and the page's least width do not fit the window.
    /// The stored widths stay as they are, so the columns widen again with the window.
    fit_max_width: Vec<(&'static str, f32)>,
}

impl DockSpecs {
    /// The width limits of a Tools or side panel.
    fn panel_limits(&self, panel: &PanelId) -> SizeLimits {
        let min = egui::vec2(self.panel_min_width, 0.0);
        match self.fit_max_width.iter().find(|(fitted, _)| *fitted == panel.name()) {
            Some((_, max)) => SizeLimits::new(egui::vec2(min.x.min(*max), 0.0), egui::vec2(*max, SizeLimits::BOUND)),
            None => SizeLimits::at_least(min),
        }
    }
}

impl DockSpecs {
    /// The specs' inputs as `app` stands.
    fn of(app: &PdfCraftApp) -> Self {
        let doc = app.active_ids().and_then(|(_, id)| app.session.get(id));
        let info = doc.map(|doc| &doc.info);
        let calc_order = app.left == LeftPanel::CalculationOrder;
        let tools_title = if calc_order {
            crate::i18n::t("Calculation order")
        } else {
            // The panel is headed by what it shows: the tool's name, or All tools (production's heading).
            match app.left {
                LeftPanel::Tool(id) => super::catalog::group(id).map_or_else(|| crate::i18n::t("All tools"), |g| crate::i18n::t(g.label)),
                _ => crate::i18n::t("All tools"),
            }
        };
        DockSpecs {
            side_labels: SIDE.into_iter().filter_map(PanelId::side).map(side_label).collect(),
            listed_layers: info.map(|info| info.layer_order.iter().filter(|row| matches!(row.item, pdfcraft_render::LayerItem::Layer(_))).count()),
            comments: info.map(crate::comments_panel::count),
            pages: info.map(|info| info.pages.len()),
            attachments: info.map(|info| info.attachments.len()),
            signed: doc.map(|doc| doc.signatures.iter().filter(|signature| signature.signed).count()),
            tools_title: tools_title.to_owned(),
            tools_footer: !calc_order && super::tools::has_footer(app),
            toolbar_title: tl!("Toolbar").to_string(),
            toolbar_cells: crate::hotbar::rail_cells(app),
            toolbar_body_height: None,
            document_title: crate::i18n::t("Document").to_owned(),
            page_min_width: 0.0,
            panel_min_width: 0.0,
            fit_max_width: Vec::new(),
        }
    }
}

impl PanelSpecs<PanelId> for DockSpecs {
    fn spec(&self, panel: &PanelId) -> PanelSpec {
        match panel {
            PanelId::Toolbar => {
                let spec = crate::hotbar::panel_spec(&self.toolbar_title, self.toolbar_cells);
                match self.toolbar_body_height {
                    Some(height) => spec.limits(SizeLimits::at_most(egui::vec2(SizeLimits::BOUND, height))),
                    None => spec,
                }
            }
            PanelId::Document => {
                PanelSpec::new(self.document_title.clone()).canvas().limits(SizeLimits::at_least(egui::vec2(self.page_min_width, 0.0)))
            }
            PanelId::Tools => {
                let spec =
                    PanelSpec::new(self.tools_title.clone()).command(CommandRef::with_params(crate::menus::PANEL, json!({ "panel": panel.name() })));
                let spec = spec.limits(self.panel_limits(panel));
                if self.tools_footer { spec.footer() } else { spec }
            }
            side => {
                let label = SIDE.iter().position(|p| p == side).and_then(|i| self.side_labels.get(i)).cloned().unwrap_or_default();
                let icon = side.side().map_or("", side_icon);
                // A titled header names every panel of its group, and the rail's nine names push the panel menu out of it.
                // With the menu at its start the header names the open panel alone.
                let mut spec = PanelSpec::new(label)
                    .menu_at_start()
                    .icon(IconSpec::svg(IconId::new(icon)))
                    .command(crate::menus::panel_command(panel.name()))
                    .limits(self.panel_limits(panel));
                let count = match side {
                    PanelId::Comments => self.comments,
                    PanelId::Layers => self.listed_layers,
                    PanelId::Pages => self.pages,
                    PanelId::Attachments => self.attachments,
                    PanelId::Signatures => self.signed,
                    _ => None,
                };
                if let Some(count) = count {
                    spec = spec.count(count);
                }
                spec
            }
        }
    }

    fn permissions(&self, panel: &PanelId) -> Permissions {
        permissions(panel)
    }
}

/// The widest each open resizable column may draw so the open columns and the page's least width fit the window:
/// the page's resulting least width and the limits of columns that must give way. A column is cut below its panel's
/// least width, down to a hard floor, before the page gives up its least width. The limits are empty when everything fits.
fn fit_max_widths(app: &PdfCraftApp, ui: &Ui, specs: &DockSpecs, shown: &dyn Fn(&PanelId) -> bool) -> (f32, Vec<(&'static str, f32)>) {
    let sizes = DockSizes::of_scope(ui);
    let spec = |panel: &PanelId| specs.spec(panel);
    // The room the columns share, and what the columns that keep their width take of it.
    let mut available = ui.available_width() - specs.page_min_width;
    let mut resizable: Vec<(Vec<PanelId>, f32)> = Vec::new();
    let mut columns: Vec<(f32, f32, f32)> = Vec::new();
    for edge in [DockEdge::Start, DockEdge::End] {
        let docked = dock_columns(&app.dock, edge);
        let mut open = false;
        for (at, (column, (width, floor))) in docked.iter().zip(sizes.natural(docked, &spec)).enumerate() {
            if !column.panels().any(shown) {
                continue;
            }
            open = true;
            let Some(floor) = floor else {
                available -= width;
                continue;
            };
            // A column that collapses shows a rail of its icons beside it, which the dock lays out as well.
            let rail =
                if !column.iconic && column.panels().all(|panel| permissions(panel).collapses) { sizes.iconic_width(column, &spec) } else { 0.0 };
            let around = rail + sizes.card_inset(at, column, &spec);
            resizable.push((column.panels().copied().collect(), around));
            columns.push((width + rail, floor + rail, HARD_FLOOR + around));
        }
        if open {
            available -= sizes.dock_gap;
        }
    }
    // The page's least width yields last: only when the panels cut to their hard floors still do not fit.
    let fitted = fit_columns(available, &columns);
    let fitted_width = fitted.iter().sum::<f32>();
    let page_min_width = if fitted_width > available { (available + specs.page_min_width - fitted_width).max(0.0) } else { specs.page_min_width };
    let mut limits = Vec::new();
    for (((panels, around), (width, ..)), fitted) in resizable.into_iter().zip(columns).zip(fitted) {
        if fitted < width - 0.5 {
            limits.extend(panels.into_iter().map(|panel| (panel.name(), (fitted - around).floor().max(0.0))));
        }
    }
    (page_min_width, limits)
}

/// Reads the specs' inputs from the app, moving the specs' revision only when one changed.
fn refresh_specs(app: &mut PdfCraftApp, ui: &Ui, shown: &dyn Fn(&PanelId) -> bool) {
    let mut specs = DockSpecs::of(app);
    // Fit the panels before giving up any of the page's least width.
    let room = dock_room(ui.available_width(), DockSizes::of_scope(ui).column);
    specs.page_min_width = room.page;
    specs.panel_min_width = room.panel;
    (specs.page_min_width, specs.fit_max_width) = fit_max_widths(app, ui, &specs, shown);
    if specs.fit_max_width.is_empty() {
        specs.panel_min_width = 0.0;
    }
    let layout = app.dock.layout();
    if let Some(PanelPlace::Node(path)) = layout.place(&PanelId::Toolbar)
        && let Some((_, parent)) = path.split_last()
        && let Some(Node::Split { axis: Axis::Y, .. }) = layout.root.as_ref().and_then(|root| node_at(root, parent))
    {
        // A top/bottom edge drop starts with a quarter of the page. Cap that frame at the
        // height of the wrapped tools, footer and grip, including for already saved layouts.
        let width = app.hotbar.layout_width.unwrap_or(ui.available_width()).max(1.0);
        let sizes = DockSizes::of_scope(ui);
        let measured = crate::hotbar::measure_rail(app, ui, width);
        specs.toolbar_body_height = Some((measured + sizes.grip - sizes.strip).max(0.0));
    }
    if *app.dock_specs != specs {
        *app.dock_specs = specs;
    }
}

/// The dock's panels over the app in one pass.
struct Panels<'a> {
    rail_height: f32,
    app: &'a mut PdfCraftApp,
}

impl DockPanels<PanelId> for Panels<'_> {
    fn footer(&mut self, panel: &PanelId, ui: &mut Ui, _cx: &mut BodyCx<'_>) {
        if *panel == PanelId::Tools {
            super::tools::footer(self.app, ui);
        }
    }

    fn rail_footer(&mut self, _: &PanelId, ui: &mut Ui, _: &mut BodyCx<'_>) {
        crate::chrome::view_rail::show(self.app, ui, self.rail_height);
    }

    fn body(&mut self, panel: &PanelId, ui: &mut Ui, cx: &mut BodyCx<'_>) {
        match panel {
            PanelId::Tools => crate::panels::left_panel(self.app, ui),
            // The rail and the page area are their groups' `group_view`.
            PanelId::Toolbar | PanelId::Document => {}
            side => {
                if let Some(side) = side.side() {
                    super::right::panel_body(self.app, ui, cx, side);
                }
            }
        }
    }

    fn group_view(&mut self, panels: &[PanelId], _active: usize, ui: &mut Ui, at: GroupAt, _cx: &mut BodyCx<'_>) -> Option<f32> {
        match at {
            GroupAt::Measure(width) if panels.contains(&PanelId::Toolbar) => Some(crate::hotbar::measure_rail(self.app, ui, width)),
            GroupAt::Show(rect) if panels.contains(&PanelId::Toolbar) => {
                if self.app.hotbar.layout_width != Some(rect.width()) {
                    self.app.hotbar.layout_width = Some(rect.width());
                    ui.ctx().request_repaint();
                }
                // The floating frame rounds surfaces that reach its bottom edge. Put
                // any spare height above the rail so its square fill cannot peek
                // through the lower corners of the window (#10267).
                if toolbar_rect(&self.app.dock).is_some() {
                    let height = crate::hotbar::measure_rail(self.app, ui, rect.width());
                    ui.add_space((rect.height() - height).max(0.0));
                }
                crate::hotbar::show_rail(self.app, ui);
                Some(rect.height())
            }
            GroupAt::Show(rect) if panels.contains(&PanelId::Document) => {
                document_view(self.app, ui, rect);
                Some(rect.height())
            }
            _ => None,
        }
    }

    fn group_header(&mut self, panels: &[PanelId], active: usize, ui: &mut Ui, _cx: &mut BodyCx<'_>) {
        let Some(panel) = panels.get(active) else { return };
        match panel {
            // PLAN: assumed `calc_order_ui::header(ui)` (pdf-forms-w12).
            PanelId::Tools => {
                if self.app.left == LeftPanel::CalculationOrder {
                    crate::calc_order_ui::header(ui);
                } else if crate::organize_panel::showing(self.app) {
                    IconButton::command(IconSpec::svg(IconId::new("chevron_left")), CommandRef::new("tools.all"))
                        .label(crate::commands::control_label("tools.all"))
                        .show(ui);
                } else if (self.app.left == LeftPanel::Tool("edit") && self.app.mode != Mode::Edit)
                    || (self.app.mode == Mode::AllTools && matches!(self.app.left, LeftPanel::Tool(_)))
                {
                    // A tool opened from All tools returns to its list; workspace tabs keep their own panels.
                    IconButton::command(IconSpec::svg(IconId::new("chevron_left")), CommandRef::new("tools.all")).show(ui);
                } else if self.app.left == LeftPanel::AllTools {
                    IconButton::command(IconSpec::svg(IconId::new("maximize_2")), CommandRef::new("tools.expand"))
                        .label(crate::commands::control_label("tools.expand"))
                        .show(ui);
                }
                if self.app.left == LeftPanel::Tool("edit") && !crate::organize_panel::showing(self.app) {
                    IconButton::command(IconId::new("settings"), "app.preferences").show(ui);
                }
            }
            PanelId::Bookmarks => super::bookmarks::header(self.app, ui),
            PanelId::Comments => self.comments_header(ui),
            _ => {}
        }
    }

    fn panel_rows(&mut self, panel: &PanelId) -> Vec<PanelRow> {
        match panel {
            PanelId::Pages => super::pages::tools_menu(&*self.app),
            PanelId::Layers => super::layers::menu_rows(&*self.app),
            PanelId::Bookmarks => super::bookmarks::options_menu(&*self.app),
            _ => Vec::new(),
        }
    }
}

impl Panels<'_> {
    fn comments_header(&mut self, ui: &mut Ui) {
        let Some((index, id)) = self.app.active_ids() else { return };
        let enabled: Vec<&str> = ["comment.hide_all", "comment.summarize", "comment.export", "comment.import", "comment.flatten"]
            .into_iter()
            .filter(|id| pdfcraft_engine::commands::command(id).is_some_and(|spec| self.app.command_enabled(spec)))
            .collect();
        let command = {
            let Some(doc) = self.app.session.get(id) else { return };
            crate::comments_panel::header(ui, doc, &mut self.app.views[index], &self.app.comment_prefs, |id| enabled.contains(&id))
        };
        if let Some(command) = command {
            self.app.run_command(&ui.ctx().clone(), command);
        }
    }
}

/// The document panel's view in `rect`: the active document alone on black in full screen, the OCR Verify screen
/// (its four panes under the window's tabs, menus and toolbar, which stay, #6485), the expanded All tools view, or
/// the page area.
fn document_view(app: &mut PdfCraftApp, ui: &mut Ui, rect: egui::Rect) {
    app.settle_document_view();
    if app.full_screen_document() {
        ui.painter().rect_filled(rect, 0.0, egui::Color32::BLACK);
        if let Some(i) = app.active {
            match crate::compare_ui::side_by_side(app, i) {
                Some((old, new)) => crate::compare_ui::compare_area(app, old, new, ui),
                None => crate::canvas::document_area(app, i, ui),
            }
        }
    } else if app.ocr_verify.open {
        crate::ocr_verify::show(app, ui);
    } else if app.mode == Mode::AllTools && app.all_tools_full && !app.hidden_interface().window_ui {
        crate::all_tools_ui::show(app, ui);
    } else {
        crate::panes::page_area(app, ui);
    }
}

/// A visible panel in the navigation rail anchors the fixed view controls. If all panels have
/// moved away or are hidden, the shell keeps the controls available on its own rail.
pub(crate) fn rail_anchor(app: &PdfCraftApp) -> Option<PanelId> {
    if app.active.is_none() || app.full_screen_document() || app.hidden_interface().window_ui || (app.mode == Mode::AllTools && app.all_tools_full) {
        return None;
    }
    let open = open_side(&app.dock);
    let checked = app.active_ids().is_some_and(|(_, id)| app.a11y.report.as_ref().is_some_and(|(d, _)| *d == id));
    dock_columns(&app.dock, rail_edge(app.rail_side)).iter().flat_map(|column| column.panels()).copied().find(|panel| {
        SIDE.contains(panel)
            && match panel {
                PanelId::Accessibility => checked || open == Some(*panel),
                PanelId::Search | PanelId::Compare => open == Some(*panel),
                _ => true,
            }
    })
}

/// Draws the dock. Call after the top bars and before the central panel.
///
/// The area gets the app's workspace `Arc` and reports every change of the pass; they are applied to `app.dock` here,
/// the area's own actions first, then the ones the bodies requested. A pass applies only what it reported.
pub fn dock(app: &mut PdfCraftApp, ui: &mut Ui) {
    let active = app.active.is_some();
    let read = app.mode == Mode::Read;
    // The expanded All tools view covers the panels but keeps the rail.
    let expanded = app.mode == Mode::AllTools && app.all_tools_full;
    // Full screen shows the document alone, and a document can hide the toolbars, the menu and the panels around it
    // in its tab (ISO 32000-2 Table 147); the tab strip stays, and F8 brings the rest back (`viewer_prefs`).
    let bare = app.full_screen_document() || app.hidden_interface().window_ui;
    let organizing = app.active_ids().and_then(|(index, _)| app.views.get(index)).is_some_and(|view| view.organize);
    let toolbar = active && !app.hotbar_hidden() && !organizing && !expanded;
    let anchor = rail_anchor(app);
    forget_a_placed_toolbar(app);
    keep_toolbar_in_the_margin(app);
    fit_tools_to_window(app, ui);
    if toolbar {
        restore_toolbar_steps(app, ui);
    }
    let workspace = Arc::clone(&app.dock);
    // The rail lists the Accessibility Checker once the document has a report, and Search and Compare only while
    // they show; their commands open them.
    let open = open_side(&workspace);
    let checked = app.active_ids().is_some_and(|(_, id)| app.a11y.report.as_ref().is_some_and(|(d, _)| *d == id));
    let listed = |panel: &PanelId| match panel {
        PanelId::Accessibility => checked || open == Some(*panel),
        PanelId::Search | PanelId::Compare => open == Some(*panel),
        _ => true,
    };
    let inset = app.notice_inset;
    // The specs leave the app while its panels borrow it, and come back with their revision.
    // Home and Combine have no side panel and no toolbar, and Read mode hides the tools and the quick toolbar, not the
    // navigation panels. A document that hides the window controls keeps the quick toolbar on its pages; full screen
    // hides it (`hotbar_hidden`), and so does the expanded All tools view, which takes the pages' place.
    let shown = |panel: &PanelId| match panel {
        PanelId::Document => true,
        PanelId::Toolbar => toolbar,
        _ if bare => false,
        PanelId::Tools => !read && !expanded,
        _ => active && !expanded && listed(panel),
    };
    refresh_specs(app, ui, &shown);
    // A reset places the toolbar by the page's edge on a pass that shows the toolbar and the Tools pane: a document that
    // hides the window controls hides the pane and the rail, and the toolbar would be placed over the pane once F8
    // brings them back.
    let place = app.place_toolbar && toolbar && shown(&PanelId::Tools);
    // The panels shown, as the set the dock keeps; its revision moves only when the set changes.
    let keep: BTreeSet<PanelKey> =
        [PanelId::Tools, PanelId::Toolbar, PanelId::Document].iter().chain(SIDE.iter()).filter(|panel| shown(panel)).map(PanelKey::of).collect();
    if *app.dock_shown != keep {
        *app.dock_shown = keep;
    }
    let shown = std::mem::take(&mut app.dock_shown);
    let specs = std::mem::take(&mut app.dock_specs);
    // The dock measures its footer before laying out the scrollable icons above it.
    // Leave room for the column bar and at least one complete panel button (#9685).
    let icons = IconicSizes::of(ui.ctx());
    let rail_height = (ui.available_height() - icons.column.bar - icons.grip - icons.cell).max(0.0);
    let mut panels = Panels { app: &mut *app, rail_height };
    // The side panels' icons are production's rail: they stay beside the expanded column, a click on one opens its
    // panel docked, and a click on the open panel's icon closes it.
    let config = DockConfig::default()
        .native_windows(false)
        .iconic_mode(IconicMode::Rail)
        .titled_headers(true)
        .tab_close_buttons(true)
        .floating_grip(true)
        .floating_rounded_body(true);
    let area = DockArea::new("Dock", Bind::given(workspace), &specs, &mut panels, config).hide(HidePanels::Except(&shown)).top_inset(inset);
    let output = match anchor {
        Some(panel) => area.rail_footer(panel).show(ui),
        None => area.show(ui),
    };
    app.dock_specs = specs;
    app.dock_shown = shown;
    // The rail shows only beside a document, so a reset waits for a pass that shows the toolbar.
    let rtl = Env::of(ui).direction.is_rtl();
    let area = output.float_space.as_ref().map(|space| space.area);
    let fitted_at = toolbar_rect(&app.dock).map(|rect| rect.min);
    let mut moved = place && place_toolbar_by_the_page(app, &output.columns, area, rtl);
    // The toolbar follows the page edge while it is hidden too (Home, Read mode), so it is beside that edge when it
    // shows again: a rail moved on Home moves the edge once a document opens.
    moved |= keep_toolbar_beside_the_page_edge(app, &output.columns, area, rtl);
    // Only a document's view shows the panels at the page's start, so only there is the page edge where it stays.
    let page_edge = active && !read && !bare && !expanded;
    if page_edge && area.is_some() && std::mem::take(&mut app.toolbar_restored) {
        moved |= settle_a_restored_toolbar(app);
    }
    if moved {
        ui.ctx().request_repaint();
    }
    let before = right_of(&app.dock);
    let toolbar_before = toolbar_rect(&app.dock);
    let actions: Vec<_> = output.actions.into_iter().chain(output.requested).collect();
    let actions = fit_the_toolbar_in_place(actions, fitted_at, toolbar_before);
    if !actions.is_empty() {
        let dock = Arc::make_mut(&mut app.dock);
        for action in actions {
            // The area drops what the workspace refuses; one refused here is stale, not the user's mistake.
            if close_in_a_split(dock, &action, app.rail_side) {
                continue;
            }
            if let Some(action) = keep_rail_icons(action) {
                drop(dock.apply(action, false, permissions));
            }
        }
    }
    keep_a_placed_toolbar(app, toolbar_before);
    let after = right_of(&app.dock);
    if after != before {
        app.right_panel_chosen(before, after);
    }
    if let Some(panel) = open_side(&app.dock).and_then(PanelId::side) {
        app.last_right = panel;
    }
}

/// The dock proposes the size of a window its content fits as a move to that size where it measured the window, `measured`.
/// The app may have moved the toolbar since, to `placed`, so its fit takes the size there instead of moving it back.
fn fit_the_toolbar_in_place(mut actions: Vec<Action<PanelId>>, measured: Option<egui::Pos2>, placed: Option<egui::Rect>) -> Vec<Action<PanelId>> {
    let (Some(measured), Some(placed)) = (measured, placed) else { return actions };
    for action in &mut actions {
        if let Action::MoveFloating { panel: PanelId::Toolbar, rect, .. } = action
            && (rect.min - measured).length() < 0.5
        {
            *rect = egui::Rect::from_min_size(placed.min, rect.size());
        }
    }
    actions
}

/// A split tab has no column to collapse. Its close button and its group's Close Tab Group return it to the rail,
/// keeping any other panel the user was reading in front.
fn return_to_rail(dock: &mut Workspace<PanelId>, panel: PanelId, side: DockSide) -> Result<(), DockError> {
    let edge = rail_edge(side);
    let group = dock_columns(dock, edge).iter().flat_map(|column| &column.groups).find(|group| group.panels.iter().any(|p| SIDE.contains(p)));
    let (target, finish) = if let Some(group) = group
        && let Some(&active) = group.active_panel()
    {
        let before = SIDE.iter().skip_while(|p| **p != panel).find(|p| group.panels.contains(p)).copied();
        let target = Target::at(active, DockPlacement::tab(before));
        let finish = if dock.layout().panel_state(&active) == PanelState::Front { Action::activate(active) } else { Action::set_iconic(panel, true) };
        (target, finish)
    } else {
        (panel_edge_target(dock, panel, edge), Action::set_iconic(panel, true))
    };
    dock.apply_all([Action::move_panel(panel, target), finish], false, permissions).map(drop)
}

/// A close of a side panel in a split returns the panel to the rail: Close its own tab, Close Tab Group every side
/// panel of the group. False for any other action, which the caller applies.
fn close_in_a_split(dock: &mut Workspace<PanelId>, action: &Action<PanelId>, side: DockSide) -> bool {
    let (Action::Close { panel, .. } | Action::CloseGroup { panel, .. }) = action else {
        return false;
    };
    if !SIDE.contains(panel) || !matches!(dock.layout().place(panel), Some(PanelPlace::Node(_))) {
        return false;
    }
    let closed = dock.layout().closed_by(action).unwrap_or_else(|_| vec![*panel]);
    for panel in closed.into_iter().filter(|p| SIDE.contains(p)) {
        let _ = return_to_rail(dock, panel, side);
    }
    true
}

/// A side panel's close collapses the rail to its icons instead of taking panels out of the layout, which would drop
/// their rail icons and leave no way back to them; Close Others in the rail's group closes nothing.
fn keep_rail_icons(action: Action<PanelId>) -> Option<Action<PanelId>> {
    match action {
        Action::Close { panel, .. } | Action::CloseGroup { panel, .. } if SIDE.contains(&panel) => Some(Action::set_iconic(panel, true)),
        Action::CloseOthers { panel, .. } if SIDE.contains(&panel) => None,
        action => Some(action),
    }
}

/// What `ui.panel` and `ui.state` report.
pub fn state(app: &PdfCraftApp) -> Value {
    let side = open_side(&app.dock);
    json!({
        "tools_side": edge_name(tools_edge(&app.dock)),
        "tools_open": app.dock.layout().contains(&PanelId::Tools),
        "rail_side": edge_name(Some(rail_edge(app.rail_side))),
        "rail_controls": if app.rail_controls_top { "top" } else { "rail" },
        "side_open": side.is_some(),
        "side_panel": side.and_then(PanelId::side).map(|r| format!("{r:?}")),
    })
}

/// The reply when the dock does not allow a change to a panel.
fn refused() -> String {
    crate::i18n::t("The dock does not allow that change to this panel").to_owned()
}

/// Opens or closes `panel` in the workspace, the one write path for panel visibility.
fn show_panel(app: &mut PdfCraftApp, panel: PanelId, visible: bool) -> Result<(), String> {
    set_shown(Arc::make_mut(&mut app.dock), panel, visible).map_err(|_| refused())
}

/// A side panel in a column collapses to an icon. A panel docked at the document's edge
/// sits in the split tree instead and closes back to its recorded place (#11133).
fn set_shown(workspace: &mut Workspace<PanelId>, panel: PanelId, visible: bool) -> Result<(), DockError> {
    // Where a panel opens when its recorded place is gone: a side panel joins the others in their column. The
    // toolbar shares its column with no panel, so it is never that place (#11520).
    let fallback = panel
        .side()
        .and_then(|_| SIDE.into_iter().find(|other| *other != panel && matches!(workspace.layout().place(other), Some(PanelPlace::Dock { .. }))));
    if panel.side().is_none() {
        return workspace.set_visible(panel, visible, fallback, false, permissions);
    }
    if visible {
        // The dock records an edge drop as a split on close. Allow that split when
        // restoring a side panel without changing what can be dropped on the document.
        workspace.set_visible(panel, true, fallback, false, |id| {
            if *id == PanelId::Document { permissions(id).accepts_splits(true) } else { permissions(id) }
        })?;
        if let Some(anchor) = fallback {
            keep_rail_order(workspace, panel, anchor);
        }
    } else if workspace.layout().panel_state(&panel) != PanelState::Front {
        return Ok(());
    }
    if matches!(workspace.layout().place(&panel), Some(PanelPlace::Node(_))) {
        // A split tab has no column to expand. set_visible already activated it.
        return if visible { Ok(()) } else { workspace.set_visible(panel, false, fallback, false, permissions) };
    }
    workspace.apply(Action::set_iconic(panel, !visible), false, permissions).map(drop)
}

/// A side panel opened as a tab beside `anchor` comes last in the group. When the group holds a side panel that the
/// rail lists after it, it moves before that panel, as `return_to_rail` does, so the group keeps the rail's order. A
/// panel that is not in the anchor's group, or already in order, stays; a move the dock refuses leaves it where it is.
fn keep_rail_order(workspace: &mut Workspace<PanelId>, panel: PanelId, anchor: PanelId) {
    let Some(edge) = edge_of(workspace, panel) else { return };
    let group = dock_columns(workspace, edge).iter().flat_map(|column| &column.groups).find(|group| group.panels.contains(&panel));
    let Some(group) = group.filter(|group| group.panels.contains(&anchor)) else { return };
    let Some(before) = SIDE.iter().skip_while(|p| **p != panel).skip(1).find(|p| group.panels.contains(p)).copied() else { return };
    let (Some(at), Some(next)) = (group.panels.iter().position(|p| *p == panel), group.panels.iter().position(|p| *p == before)) else { return };
    if at < next {
        return;
    }
    let target = Target::at(before, DockPlacement::tab(Some(before)));
    drop(workspace.apply_all([Action::move_panel(panel, target), Action::activate(panel)], false, permissions));
}

/// The side panel `workspace` has open, `None` when every side panel is closed.
pub(crate) fn right_of(workspace: &Workspace<PanelId>) -> Option<RightPanel> {
    open_side(workspace).and_then(PanelId::side)
}

/// Opens or closes `panel`, telling the user when the dock refuses.
pub(crate) fn set_panel_visible(app: &mut PdfCraftApp, panel: PanelId, visible: bool) {
    if let Err(error) = show_panel(app, panel, visible) {
        app.notify(error);
    }
}

/// Whether the left panel `panel` is the one the tool panels show and the dock has them open.
pub(crate) fn panel_visible(app: &PdfCraftApp, panel: LeftPanel) -> bool {
    app.left == panel && app.dock.layout().contains(&PanelId::Tools)
}

/// The side-panel icons sit outside a toolbar docked at the same edge.
fn panel_edge_target(dock: &Workspace<PanelId>, panel: PanelId, edge: DockEdge) -> Target<PanelId> {
    if SIDE.contains(&panel) && edge_of(dock, PanelId::Toolbar) == Some(edge) {
        Target::at(PanelId::Toolbar, DockPlacement::column(false))
    } else {
        edge_target(dock, edge)
    }
}

/// Moves the column holding `panel` to the `edge` dock.
fn move_to_edge(app: &mut PdfCraftApp, panel: PanelId, edge: DockEdge) -> Result<(), String> {
    if !app.dock.layout().contains(&panel) {
        return Err(format!("open the {} panel first", panel.name()));
    }
    if edge_of(&app.dock, panel) == Some(edge) {
        return Ok(());
    }
    let to = panel_edge_target(&app.dock, panel, edge);
    Arc::make_mut(&mut app.dock).apply(Action::move_column(panel, to), false, permissions).map(drop).map_err(|_| refused())
}

/// Puts the rail, and the side panels that share its edge, on `side`. The toolbar goes along only while it is docked at
/// the rail's edge: a floating toolbar, or one docked at the other edge, stays where the user put it (#9348).
pub(crate) fn set_rail_side(app: &mut PdfCraftApp, side: DockSide) -> Result<(), String> {
    let edge = rail_edge(side);
    let toolbar = (edge_of(&app.dock, PanelId::Toolbar) == Some(rail_edge(app.rail_side))).then_some(PanelId::Toolbar);
    for panel in toolbar.into_iter().chain(SIDE) {
        if app.dock.layout().contains(&panel) {
            move_to_edge(app, panel, edge)?;
        }
    }
    app.rail_side = side;
    Ok(())
}

/// The edge the tools panel is docked at, or for a closed one the edge it opens at; `None` when it floats.
fn tools_edge(workspace: &Workspace<PanelId>) -> Option<DockEdge> {
    if workspace.layout().contains(&PanelId::Tools) {
        return edge_of(workspace, PanelId::Tools);
    }
    let mut opened = workspace.clone();
    set_shown(&mut opened, PanelId::Tools, true).ok()?;
    edge_of(&opened, PanelId::Tools)
}

/// Whether the tools panel is docked at the end edge, or a closed one opens there; `false` at the start edge.
pub(crate) fn tools_on_right(app: &PdfCraftApp) -> bool {
    tools_edge(&app.dock) == Some(DockEdge::End)
}

/// Docks the tools panel at the end (`on_right`) or the start edge. A closed panel stays closed and opens at that edge
/// (#9451): it is opened, moved and closed again, so the dock records the new place.
pub(crate) fn set_tools_on_right(app: &mut PdfCraftApp, on_right: bool) -> Result<(), String> {
    let edge = if on_right { DockEdge::End } else { DockEdge::Start };
    if app.dock.layout().contains(&PanelId::Tools) {
        return move_to_edge(app, PanelId::Tools, edge);
    }
    // A closed pane that floats has no edge and reads as the start edge: leave it alone unless the side changes.
    if tools_on_right(app) == on_right {
        return Ok(());
    }
    let move_closed = |workspace: &mut Workspace<PanelId>| -> Result<(), DockError> {
        set_shown(workspace, PanelId::Tools, true)?;
        let to = edge_target(workspace, edge);
        workspace.apply(Action::move_column(PanelId::Tools, to), false, permissions)?;
        set_shown(workspace, PanelId::Tools, false)
    };
    // Tried on a copy first, so a refused step leaves the dock as it was.
    move_closed(&mut (*app.dock).clone()).map_err(|_| refused())?;
    move_closed(Arc::make_mut(&mut app.dock)).map_err(|_| refused())
}

fn edge_param(value: &str, key: &str) -> Result<DockEdge, String> {
    match value {
        "left" => Ok(DockEdge::Start),
        "right" => Ok(DockEdge::End),
        _ => Err(format!("{key} must be left or right")),
    }
}

/// `ui.panel {panel, open?, edge?}`, `ui.panel {rail_side}`, `ui.panel {rail_controls: "rail" | "top"}` (the view
/// controls in the rail or in a bar above the document) and `ui.dock.reset` (`reset`).
///
/// A request is checked whole before anything changes. Panel sizes are not parameters: they are the dock's, set by
/// dragging a divider or by `ui.dock.apply`.
pub fn command(app: &mut PdfCraftApp, reset: bool, params: &Value) -> Result<Value, String> {
    if reset {
        Arc::make_mut(&mut app.dock).replace(default_workspace(app.rail_side));
        app.place_toolbar = true;
        return Ok(json!({ "side_panels": state(app) }));
    }
    if params.get("width").is_some_and(|width| !width.is_null()) {
        return Err("panel sizes are set by dragging a divider or by ui.dock.apply".into());
    }
    let rail = match params.get("rail_side") {
        None | Some(Value::Null) => None,
        Some(Value::String(side)) if side == "toggle" => {
            Some(if rail_edge(app.rail_side) == DockEdge::Start { DockSide::End } else { DockSide::Start })
        }
        Some(value) => {
            let edge = edge_param(value.as_str().unwrap_or_default(), "rail_side")?;
            Some(if edge == DockEdge::Start { DockSide::Start } else { DockSide::End })
        }
    };
    let controls = match params.get("rail_controls") {
        None | Some(Value::Null) => None,
        Some(Value::String(place)) if place == "top" || place == "rail" => Some(place == "top"),
        Some(_) => return Err("rail_controls must be \"rail\" or \"top\"".into()),
    };
    let panel = match params.get("panel") {
        None | Some(Value::Null) if rail.is_some() || controls.is_some() => None,
        value => {
            let name = value.and_then(Value::as_str).ok_or("panel must be \"tools\", \"toolbar\", \"side\" or a side panel's name")?;
            Some(if name == "side" {
                PanelId::from(app.last_right)
            } else {
                PanelId::parse(name).ok_or("panel must be \"tools\", \"toolbar\", \"side\" or a side panel's name")?
            })
        }
    };
    let open = match params.get("open") {
        None | Some(Value::Null) => None,
        Some(value) => Some(value.as_bool().ok_or("open must be a boolean")?),
    };
    let edge = match params.get("edge") {
        None | Some(Value::Null) => None,
        Some(value) => Some(edge_param(value.as_str().unwrap_or_default(), "edge")?),
    };
    if let Some(panel) = panel {
        if let Some(open) = open {
            show_panel(app, panel, open)?;
        }
        if let Some(edge) = edge {
            move_to_edge(app, panel, edge)?;
        }
    }
    if let Some(side) = rail {
        set_rail_side(app, side)?;
    }
    if let Some(top) = controls {
        app.set_live_rail_controls_top(top);
    }
    Ok(json!({ "side_panels": state(app) }))
}

/// `ui.dock.apply {action}`: one dock action applied to the workspace under the panels' permissions.
#[cfg(not(target_arch = "wasm32"))]
pub fn dock_method(app: &mut PdfCraftApp, method: &str, params: &Value) -> Option<Result<Value, String>> {
    let toolbar_before = toolbar_rect(&app.dock);
    let result = dock_rpc::dock_method(Arc::make_mut(&mut app.dock), &*app.dock_specs, false, method, params);
    keep_a_placed_toolbar(app, toolbar_before);
    result
}

/// The framework's dock table is the desktop's (`craft::automation::dock`): the web answers no dock method.
#[cfg(target_arch = "wasm32")]
pub fn dock_method(_app: &mut PdfCraftApp, _method: &str, _params: &Value) -> Option<Result<Value, String>> {
    None
}

/// The dock's layout for `ui.inspect`.
#[cfg(not(target_arch = "wasm32"))]
pub fn dock_inspect(app: &PdfCraftApp) -> Value {
    dock_rpc::inspect(&app.dock)
}

/// The dock's layout for `ui.inspect`: the web has no dock table to read it with.
#[cfg(target_arch = "wasm32")]
pub fn dock_inspect(_app: &PdfCraftApp) -> Value {
    Value::Null
}

/// What [`migrate`] read from settings written before the dock.
pub(crate) struct Migrated {
    /// The arrangement the old layout stood for.
    pub workspace: Workspace<PanelId>,
    /// The side the old rail was on.
    pub rail_side: DockSide,
}

/// The old layout's facts, from either old format.
struct Old {
    tools_right: bool,
    rail: DockSide,
    tools_open: bool,
    tools_width: Option<f64>,
    side_open: bool,
    side_width: Option<f64>,
}

/// Where the old docking tree held a panel.
struct Found {
    /// The panel's group held only it: a tab group or stack of its own.
    alone: bool,
    /// The innermost split around the panel's own group.
    split: Option<Split>,
}

struct Split {
    horizontal: bool,
    /// The panel is in the split's second (right or bottom) child.
    second: bool,
    /// The split's fixed size, when it is the panel's side.
    size: Option<f64>,
}

/// The pixel size of `size` (`{"FixedFirst": w}` or `{"FixedSecond": w}`) when it fixes the side
/// the panel is on.
fn fixed_size(size: Option<&Value>, second: bool) -> Option<f64> {
    let key = if second { "FixedSecond" } else { "FixedFirst" };
    size?.get(key)?.as_f64()
}

fn group_ids(node: &Value) -> Option<Vec<&str>> {
    if let Some(tabs) = node.get("Tabs") {
        return Some(tabs.get("panels")?.as_array()?.iter().filter_map(Value::as_str).collect());
    }
    let entries = node.get("Stack")?.get("entries")?.as_array()?;
    Some(entries.iter().filter_map(|entry| entry.get("panel")?.as_str()).collect())
}

fn find(node: &Value, panel: &str, depth: usize) -> Option<Found> {
    if depth > MAX_DEPTH {
        return None;
    }
    if let Some(ids) = group_ids(node) {
        return ids.contains(&panel).then(|| Found { alone: ids.iter().all(|id| *id == panel), split: None });
    }
    let split = node.get("Split")?;
    for (key, second) in [("first", false), ("second", true)] {
        if let Some(mut found) = split.get(key).and_then(|child| find(child, panel, depth + 1)) {
            // A panel sharing its group was placed by its group, not by a split.
            if found.alone && found.split.is_none() {
                let horizontal = split.get("axis").and_then(Value::as_str) == Some("Horizontal");
                found.split = Some(Split { horizontal, second, size: fixed_size(split.get("size"), second) });
            }
            return Some(found);
        }
    }
    None
}

/// Whether `node`'s splits nest deeper than [`find`] walks.
fn too_deep(node: &Value, depth: usize) -> bool {
    if depth > MAX_DEPTH {
        return true;
    }
    node.get("Split").is_some_and(|split| ["first", "second"].into_iter().any(|key| split.get(key).is_some_and(|child| too_deep(child, depth + 1))))
}

/// The old layout's saved place of a closed panel: whether it was on the right and its width.
fn hidden_place<'a>(old: &'a Value, panel: &str) -> Option<&'a Value> {
    old.get("hidden")?.as_array()?.iter().find_map(|entry| {
        let pair = entry.as_array()?;
        (pair.first()?.as_str()? == panel).then(|| pair.get(1)).flatten()
    })
}

fn floating_contains(old: &Value, panel: &str) -> bool {
    old.get("layout").and_then(|l| l.get("floating")).and_then(Value::as_array).is_some_and(|groups| {
        groups.iter().any(|group| group.get("panels").and_then(Value::as_array).is_some_and(|ids| ids.iter().any(|id| id.as_str() == Some(panel))))
    })
}

/// A panel of the old layout: on the right edge, open, and its width where the layout stated it
/// in points. A floating or tabbed panel counts as on the left, as the old Tools side reading did.
fn old_panel(old: &Value, panel: &str) -> (bool, bool, Option<f64>) {
    let root = old.get("layout").and_then(|l| l.get("root"));
    if let Some(found) = root.and_then(|root| find(root, panel, 0)) {
        return match found.split {
            Some(split) if split.horizontal => (split.second, true, split.size),
            _ => (false, true, None),
        };
    }
    if floating_contains(old, panel) {
        return (false, true, None);
    }
    let Some(place) = hidden_place(old, panel) else { return (false, false, None) };
    let right = place.get("placement").and_then(|p| p.get("Split")).and_then(Value::as_str) == Some("Right");
    let left = place.get("placement").and_then(|p| p.get("Split")).and_then(Value::as_str) == Some("Left");
    let size = if right || left { fixed_size(place.get("size"), right) } else { None };
    (right, false, size)
}

/// The `side_panels` value of version 1.
fn read_side_panels(value: &Value) -> Option<Old> {
    if value.get("version").and_then(Value::as_u64) != Some(1) {
        return None;
    }
    let text = |key: &str| value.get(key).and_then(Value::as_str);
    let width = |key: &str| value.get(key).and_then(Value::as_f64);
    Some(Old {
        tools_right: text("tools_side") == Some("right"),
        rail: if text("rail_side") == Some("left") { DockSide::Start } else { DockSide::End },
        tools_open: value.get("tools_open").and_then(Value::as_bool).unwrap_or(true),
        tools_width: width("tools_width"),
        side_open: true,
        side_width: width("side_width"),
    })
}

/// The old `docking` value (craft-ui's `Workspace`) as plain JSON. `None` when it has no document view, which the
/// old layout always held.
fn read_docking(saved: &Value) -> Option<Old> {
    let old = saved.get("docking")?;
    let root = old.get("layout")?.get("root")?;
    // A tree deeper than the walk reads is cut off whole, not read as one that lacks its panels.
    if too_deep(root, 0) {
        return None;
    }
    find(root, "canvas", 0)?;
    let (tools_right, tools_open, tools_width) = old_panel(old, "tools");
    let (_, side_open, side_width) = old_panel(old, "inspector");
    Some(Old {
        tools_right,
        rail: DockSide::End,
        tools_open: saved.get("docking_left_open").and_then(Value::as_bool).unwrap_or(tools_open),
        tools_width,
        side_open,
        side_width,
    })
}

/// The workspace `old` stands for, with its pixel widths when `widths`.
fn build(old: &Old, right: Option<RightPanel>, widths: bool) -> Option<Workspace<PanelId>> {
    let mut workspace = default_workspace(old.rail);
    let apply = |workspace: &mut Workspace<PanelId>, action| workspace.apply(action, false, permissions).ok();
    if old.tools_right {
        let to = edge_target(&workspace, DockEdge::End);
        let moved = workspace.apply(Action::move_column(PanelId::Tools, to), false, permissions);
        moved.ok()?;
    }
    let side = right.filter(|_| old.side_open).map(PanelId::from);
    if let Some(side) = side {
        set_shown(&mut workspace, side, true).ok()?;
    }
    if !old.tools_open {
        workspace.set_visible(PanelId::Tools, false, None, false, permissions).ok()?;
    }
    if widths {
        if let (true, Some(width)) = (old.tools_open, old.tools_width) {
            apply(&mut workspace, Action::resize_column(PanelId::Tools, width as f32))?;
        }
        if let (Some(side), Some(width)) = (side, old.side_width) {
            apply(&mut workspace, Action::resize_column(side, width as f32))?;
        }
    }
    Some(workspace)
}

/// Reads the layout of settings written before the dock: `side_panels`, else the older `docking`, with the side panel
/// that was open in `docking_right`. Nothing in it is an error: a malformed or unknown value gives `None`, and the
/// caller takes [`default_workspace`]. A width the dock refuses is dropped and the rest kept.
pub(crate) fn migrate(saved: &Value) -> Option<Migrated> {
    let old = match saved.get("side_panels") {
        Some(value) => read_side_panels(value)?,
        None => read_docking(saved)?,
    };
    let right = saved.get("docking_right").and_then(|v| serde_json::from_value::<Option<RightPanel>>(v.clone()).ok()).flatten();
    let workspace = build(&old, right, true).or_else(|| build(&old, right, false))?;
    Some(Migrated { workspace, rail_side: old.rail })
}

#[cfg(test)]
mod tests {
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    use super::*;

    /// A group whose selected tab is not a side panel is passed over for the next group that holds one.
    #[test]
    fn the_active_side_tab_is_a_side_panel_when_side_panels_share_groups() {
        let mixed = Column::new(vec![Group::new(vec![PanelId::Tools, SIDE[0]], 0), Group::new(SIDE[1..].to_vec(), 2)]);
        let root = Node::split(Axis::X, SplitSize::Ratio(PAGE_SHARE), Node::tabs(vec![PanelId::Document], 0), Node::dock(DockEdge::End, vec![mixed]));
        let workspace = Workspace::new(Layout::new(Some(root), Vec::new()));
        assert_eq!(active_side_tab(&workspace), Some(SIDE[3]));
    }

    /// The dock's fit is proposed where it measured the toolbar, give or take the rounding of its trip through the float
    /// area's space. A move to anywhere else is the user's and stays.
    #[test]
    fn the_toolbars_fit_follows_it_past_rounding_and_its_moves_do_not() {
        let size = egui::vec2(48.0, 300.0);
        let measured = egui::pos2(210.1, 14.3);
        let placed = egui::Rect::from_min_size(egui::pos2(260.0, 14.3), egui::vec2(48.0, 400.0));
        let fitted = |at: egui::Pos2| {
            let proposed = vec![Action::move_floating(PanelId::Toolbar, egui::Rect::from_min_size(at, size))];
            fit_the_toolbar_in_place(proposed, Some(measured), Some(placed))
        };
        let at = |at: egui::Pos2| vec![Action::move_floating(PanelId::Toolbar, egui::Rect::from_min_size(at, size))];
        assert_eq!(fitted(measured), at(placed.min));
        assert_eq!(fitted(measured + egui::vec2(0.0001, -0.0001)), at(placed.min));
        assert_eq!(fitted(measured + egui::vec2(3.0, 0.0)), at(measured + egui::vec2(3.0, 0.0)));
    }

    #[test]
    fn new_workspace_floats_the_toolbar() {
        for side in [DockSide::Start, DockSide::End] {
            let workspace = default_workspace(side);
            assert!(workspace.layout().validate().is_ok());
            assert_eq!(edge_of(&workspace, PanelId::Toolbar), None);
            assert!(workspace.layout().floating.iter().any(|window| window.contains(&PanelId::Toolbar)));
        }
    }

    fn tabs(panels: &[&str]) -> Value {
        json!({"Tabs": {"panels": panels, "active": 0}})
    }

    fn split(size: Value, first: Value, second: Value) -> Value {
        json!({"Split": {"axis": "Horizontal", "size": size, "first": first, "second": second}})
    }

    fn workspace(root: Value, floating: Value, hidden: Value) -> Value {
        json!({"docking": {"layout": {"root": root, "floating": floating}, "hidden": hidden}})
    }

    fn with_side(mut saved: Value, panel: &str) -> Value {
        saved["docking_right"] = json!(panel);
        saved
    }

    /// An old layout migrates to the panels' edges and open state, whatever the old widths were.
    #[test]
    fn an_old_saved_layout_migrates_to_the_dock_workspace() {
        let hidden_place = |side: &str, size: f64| json!({"floating": null, "anchor": "canvas", "placement": {"Split": side}, "size": {"FixedSecond": size}, "stack": null, "sibling": ["canvas"]});
        // (case, saved, Tools open, Tools edge, side panel open)
        let cases = [
            (
                "docked default",
                with_side(
                    workspace(
                        split(
                            json!({"FixedFirst": 300.0}),
                            tabs(&["tools"]),
                            split(json!({"FixedSecond": 400.0}), tabs(&["canvas"]), tabs(&["inspector"])),
                        ),
                        json!([]),
                        json!([]),
                    ),
                    "Bookmarks",
                ),
                true,
                DockEdge::Start,
                true,
            ),
            (
                "tools on the right",
                workspace(
                    split(
                        json!({"FixedSecond": 330.0}),
                        tabs(&["canvas"]),
                        split(json!({"FixedSecond": 290.0}), tabs(&["inspector"]), tabs(&["tools"])),
                    ),
                    json!([]),
                    json!([]),
                ),
                true,
                DockEdge::End,
                false,
            ),
            (
                "floated tools",
                workspace(
                    split(json!({"FixedSecond": 360.0}), tabs(&["canvas"]), tabs(&["inspector"])),
                    json!([{"panels": ["tools"], "active": 0, "rect": [10.0, 20.0, 300.0, 400.0]}]),
                    json!([]),
                ),
                true,
                DockEdge::Start,
                false,
            ),
            (
                "tools tabbed with the inspector",
                with_side(
                    workspace(split(json!({"FixedSecond": 350.0}), tabs(&["canvas"]), tabs(&["inspector", "tools"])), json!([]), json!([])),
                    "Pages",
                ),
                true,
                DockEdge::Start,
                true,
            ),
            (
                "hidden inspector and tools",
                with_side(
                    workspace(
                        tabs(&["canvas"]),
                        json!([]),
                        json!([["inspector", hidden_place("Right", 380.0)], ["tools", hidden_place("Right", 300.0)]]),
                    ),
                    "Bookmarks",
                ),
                false,
                DockEdge::End,
                false,
            ),
            (
                "version 1 value",
                with_side(
                    json!({"side_panels": {"version": 1, "tools_side": "right", "tools_open": true, "tools_width": 300.0, "side_width": 400.0}}),
                    "Pages",
                ),
                true,
                DockEdge::End,
                true,
            ),
        ];
        for (name, saved, tools_open, edge, side_open) in cases {
            let migrated = migrate(&saved).unwrap_or_else(|| panic!("{name}: not migrated"));
            assert_eq!(migrated.workspace.layout().contains(&PanelId::Tools), tools_open, "{name}: Tools open");
            if tools_open {
                assert_eq!(edge_of(&migrated.workspace, PanelId::Tools), Some(edge), "{name}: Tools edge");
            }
            assert_eq!(open_side(&migrated.workspace).is_some(), side_open, "{name}: side panel open");
            assert_eq!(migrated.rail_side, DockSide::End, "{name}: rail side");
        }
        let left = migrate(&json!({"side_panels": {"version": 1, "rail_side": "left"}})).expect("migrates");
        assert_eq!(left.rail_side, DockSide::Start);
    }

    #[test]
    fn malformed_values_give_the_default_workspace() {
        let default = default_workspace(DockSide::End);
        let take = |saved: &Value| migrate(saved).map_or_else(|| default.clone(), |m| m.workspace);
        for saved in [
            json!({"docking": "not a layout"}),
            json!({"docking": {"layout": [1, 2]}}),
            json!({"docking": {"layout": {"root": {"Split": {"axis": 3, "size": {"FixedFirst": "wide"}, "first": null}}}}}),
            json!({"side_panels": {"version": 2, "tools_side": "right"}}),
            json!({"side_panels": "right"}),
        ] {
            assert_eq!(take(&saved), default, "{saved}");
        }
        // Deep trees are cut off rather than walked.
        let mut deep = tabs(&["tools"]);
        for _ in 0..200 {
            deep = split(json!({"Ratio": 0.5}), tabs(&["canvas"]), deep);
        }
        assert_eq!(take(&workspace(deep, json!([]), json!([]))), default);
    }

    fn harness(setup: impl FnOnce(&mut PdfCraftApp) + 'static) -> Harness<'static, PdfCraftApp> {
        let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
            crate::PdfCraftApp::install_runtime(&cc.egui_ctx);
            {
                let mut app = PdfCraftApp::for_unit_tests();
                app.set_option(&egui::Context::default(), "language", "en").unwrap();
                setup(&mut app);
                app
            }
        });
        h.run_steps(6);
        h
    }

    fn toolbar_x(h: &Harness<'static, PdfCraftApp>) -> f32 {
        h.state().dock.layout().floating.iter().find(|window| window.contains(&PanelId::Toolbar)).map_or(f32::NAN, |window| window.rect.min.x)
    }

    /// A page edge that creeps by less than a point a pass, as a slow divider drag moves it, still carries the floating
    /// toolbar along once the steps add up (#9348).
    #[test]
    fn the_toolbar_follows_an_edge_that_moves_by_fractions_of_a_point() {
        let mut h = harness(|_| {});
        let area = egui::Rect::from_min_max(egui::pos2(0.0, 80.0), egui::pos2(1400.0, 900.0));
        let start = toolbar_x(&h);
        let tools = |right: f32| [(PanelId::Tools, egui::Rect::from_min_max(egui::pos2(0.0, 80.0), egui::pos2(right, 900.0)))];
        for step in 0..=10 {
            keep_toolbar_beside_the_page_edge(h.state_mut(), &tools(start - TOOLBAR_INSET + 0.4 * step as f32), Some(area), false);
        }
        assert!(toolbar_x(&h) - start > 2.0, "the edge moved 4 points and the toolbar from {start} to {}", toolbar_x(&h));
    }

    /// A right-to-left interface mirrors the dock, so its start edge is on the right: the floating toolbar stays where
    /// it is instead of following that edge out of the window (#9348).
    #[test]
    fn a_mirrored_dock_leaves_the_toolbar_where_it_is() {
        let mut h = harness(|_| {});
        let area = egui::Rect::from_min_max(egui::pos2(0.0, 80.0), egui::pos2(1400.0, 900.0));
        let start = toolbar_x(&h);
        let tools = |right: f32| [(PanelId::Tools, egui::Rect::from_min_max(egui::pos2(right - TOOLS_WIDTH, 80.0), egui::pos2(right, 900.0)))];
        keep_toolbar_beside_the_page_edge(h.state_mut(), &tools(start - TOOLBAR_INSET), Some(area), false);
        keep_toolbar_beside_the_page_edge(h.state_mut(), &tools(area.right()), Some(area), true);
        assert_eq!(toolbar_x(&h), start, "the mirrored dock moved the toolbar");
    }

    /// A toolbar moved, and the Tools pane resized, before the next pass (two `ui.dock.apply` requests in a row) stays
    /// where it was put instead of following the pane's edge from where it was.
    #[test]
    fn a_toolbar_placed_while_the_tools_pane_resizes_stays_where_it_was_put() {
        let mut h = harness(|_| {});
        let start = toolbar_rect(&h.state().dock).expect("a floating toolbar");
        let tools = |h: &Harness<'static, PdfCraftApp>| {
            dock_columns(&h.state().dock, DockEdge::Start)
                .iter()
                .find(|column| column.panels().any(|p| *p == PanelId::Tools))
                .and_then(|column| column.width)
        };
        let width = tools(&h).expect("a Tools column with a width");
        let put = start.translate(egui::vec2(30.0, 0.0));
        for action in [Action::move_floating(PanelId::Toolbar, put), Action::resize_column(PanelId::Tools, width + 100.0)] {
            let params = json!({ "action": serde_json::to_value(action).expect("an action serializes") });
            dock_method(h.state_mut(), "ui.dock.apply", &params).expect("a dock method").expect("the action applies");
        }
        h.run_steps(4);
        assert!(tools(&h).is_some_and(|wide| wide > width + 50.0), "the Tools pane did not widen");
        assert!((toolbar_x(&h) - put.left()).abs() < 0.5, "the toolbar put at {} moved to {}", put.left(), toolbar_x(&h));
    }

    /// A reset in a mirrored dock, whose start edge is on the right, leaves the toolbar where the default arrangement
    /// put it, instead of past the window's right edge.
    #[test]
    fn a_reset_in_a_mirrored_dock_leaves_the_toolbar_where_it_is() {
        let mut h = harness(|_| {});
        let area = egui::Rect::from_min_max(egui::pos2(0.0, 80.0), egui::pos2(1400.0, 900.0));
        let start = toolbar_x(&h);
        let tools = [(PanelId::Tools, egui::Rect::from_min_max(egui::pos2(area.right() - TOOLS_WIDTH, 80.0), egui::pos2(area.right(), 900.0)))];
        h.state_mut().place_toolbar = true;
        place_toolbar_by_the_page(h.state_mut(), &tools, Some(area), true);
        assert_eq!(toolbar_x(&h), start, "the mirrored dock moved the toolbar");
    }

    /// L-310: the floating quick toolbar stays in the page area's left margin: closing the Tools pane carries it to the
    /// window's start with the page area, and opening the pane puts it back beside the pane, never over the page text.
    #[test]
    fn the_toolbar_follows_the_page_areas_left_edge() {
        let mut closed = harness(|app| app.set_left_open(false));
        assert!(toolbar_x(&closed) < TOOLS_WIDTH * 0.5, "left closed: the toolbar at {}", toolbar_x(&closed));
        closed.state_mut().set_left_open(true);
        closed.run_steps(4);
        assert!(toolbar_x(&closed) > closed.state().default_tools_width, "left open again: the toolbar at {}", toolbar_x(&closed));
        let open = harness(|_| {});
        assert!(toolbar_x(&open) > open.state().default_tools_width, "the default arrangement keeps the toolbar beside the Tools pane");
    }

    /// A toolbar dragged further into the page than one toolbar width, which the page edge then moves past, is put just
    /// past the new edge instead of staying over the Tools pane.
    #[test]
    fn a_toolbar_the_page_edge_moves_past_ends_beside_the_edge() {
        let mut h = harness(|_| {});
        let rect = toolbar_rect(&h.state().dock).expect("a floating toolbar");
        move_toolbar(h.state_mut(), rect.translate(egui::vec2(340.0 - rect.left(), 0.0)));
        h.state_mut().toolbar_margin = Some((282.0, 340.0));
        let area = egui::Rect::from_min_max(egui::pos2(0.0, 80.0), egui::pos2(1400.0, 900.0));
        let tools = [(PanelId::Tools, egui::Rect::from_min_max(egui::pos2(322.0, 80.0), egui::pos2(594.0, 900.0)))];
        keep_toolbar_beside_the_page_edge(h.state_mut(), &tools, Some(area), false);
        assert!(toolbar_x(&h) >= 594.0, "the edge moved to 594 and the toolbar is at {}", toolbar_x(&h));
    }

    /// Closing and reopening Tools preserves a toolbar dragged farther into the page than its edge-following strip.
    #[test]
    fn closing_and_reopening_start_tools_preserves_a_dragged_toolbar() {
        let mut h = harness(|_| {});
        let rect = toolbar_rect(&h.state().dock).expect("a floating toolbar");
        move_toolbar(h.state_mut(), rect.translate(egui::vec2(rect.width() * 2.0, 0.0)));
        h.run_steps(4);
        let placed = toolbar_x(&h);
        h.state_mut().set_left_open(false);
        h.run_steps(4);
        assert!(toolbar_x(&h) < placed - 0.5, "closing Start Tools moves the toolbar with the page edge");
        h.state_mut().set_left_open(true);
        h.run_steps(4);
        assert!((toolbar_x(&h) - placed).abs() < 0.5, "reopening Tools moved the dragged toolbar from {placed} to {}", toolbar_x(&h));
    }

    /// Closing and opening a Tools pane docked at the end edge does not move the page area's left edge, so it leaves
    /// the toolbar where it is.
    #[test]
    fn closing_tools_at_the_end_edge_leaves_the_toolbar_alone() {
        let mut h = harness(|app| {
            command(app, false, &json!({"panel": "tools", "edge": "right"})).unwrap();
        });
        h.run_steps(4);
        let before = toolbar_x(&h);
        h.state_mut().set_left_open(false);
        h.run_steps(4);
        assert_eq!(toolbar_x(&h), before, "closing Tools moved the toolbar");
        h.state_mut().set_left_open(true);
        h.run_steps(4);
        assert_eq!(toolbar_x(&h), before, "opening Tools moved the toolbar");
    }

    fn tools_x(h: &Harness<'static, PdfCraftApp>) -> f32 {
        h.get_by_label("Expand all tools").rect().center().x
    }

    /// Launching from a saved closed-Tools layout is not a new close action: the saved toolbar position stays put.
    #[test]
    fn launching_with_tools_closed_preserves_the_saved_toolbar_position() {
        let mut saved = harness(|app| app.set_left_open(false));
        let rect = toolbar_rect(&saved.state().dock).expect("a floating toolbar");
        move_toolbar(saved.state_mut(), rect.translate(egui::vec2(600.0 - rect.left(), 0.0)));
        saved.run_steps(4);
        let placed = toolbar_x(&saved);
        let snapshot = saved.state().settings_snapshot();
        let restored = harness(move |app| app.apply_settings(&snapshot));
        assert!(!restored.state().dock.layout().contains(&PanelId::Tools), "Tools stays closed on launch");
        assert!(
            (toolbar_x(&restored) - placed).abs() < 0.5,
            "restoring closed Tools moved the saved toolbar from {placed} to {}",
            toolbar_x(&restored)
        );
    }

    /// A panel moved to the other edge is there again in a new app restored from the saved settings.
    #[test]
    fn saved_value_round_trips() {
        let default = harness(|_| {});
        assert!(tools_x(&default) < 700.0, "Tools start at the left");
        let mut moved = harness(|app| {
            command(app, false, &json!({"panel": "tools", "edge": "right"})).unwrap();
        });
        moved.run_steps(3);
        assert!(tools_x(&moved) > 700.0);
        let snapshot = moved.state().settings_snapshot();
        let restored = harness(move |app| app.apply_settings(&snapshot));
        assert!(tools_x(&restored) > 700.0);
    }

    #[test]
    fn returning_a_split_tab_keeps_the_open_rail_panel_in_front() {
        let mut workspace = default_workspace(DockSide::Start);
        set_shown(&mut workspace, PanelId::Comments, true).unwrap();
        let target = Target::at(PanelId::Document, DockPlacement::Edge(DockSide::Bottom));
        workspace.apply(Action::move_panel(PanelId::Bookmarks, target), false, permissions).unwrap();
        return_to_rail(&mut workspace, PanelId::Bookmarks, DockSide::Start).unwrap();
        assert_eq!(workspace.layout().panel_state(&PanelId::Comments), PanelState::Front);
        assert_eq!(workspace.layout().panel_state(&PanelId::Bookmarks), PanelState::Open);
        assert_eq!(edge_of(&workspace, PanelId::Bookmarks), Some(DockEdge::Start));
    }

    #[test]
    fn a_returning_panel_rebuilds_the_rail_outside_the_toolbar() {
        let mut dock = default_workspace(DockSide::End);
        let beside_rail = Target::at(PanelId::Bookmarks, DockPlacement::column(true));
        dock.apply(Action::move_column(PanelId::Toolbar, beside_rail), false, permissions).unwrap();
        let other_edge = edge_target(&dock, DockEdge::Start);
        dock.apply(Action::move_column(PanelId::Comments, other_edge), false, permissions).unwrap();
        let above = Target::at(PanelId::Document, DockPlacement::Edge(DockSide::Top));
        dock.apply(Action::move_panel(PanelId::Bookmarks, above), false, permissions).unwrap();
        return_to_rail(&mut dock, PanelId::Bookmarks, DockSide::End).unwrap();
        let order: Vec<_> = dock_columns(&dock, DockEdge::End).iter().flat_map(|column| column.panels().copied()).collect();
        assert_eq!(order, [PanelId::Bookmarks, PanelId::Toolbar]);
    }

    /// A panel closed in a split comes back even when the panel its place was recorded against has since
    /// returned to the rail (#11520).
    #[test]
    fn a_side_panel_reopens_after_its_split_neighbour_returned_to_the_rail() {
        let mut dock = default_workspace(DockSide::Start);
        // Pages above the document, then Bookmarks above both: Bookmarks' recorded anchor is Pages.
        for panel in [PanelId::Pages, PanelId::Bookmarks] {
            let above = Target::at(PanelId::Document, DockPlacement::Edge(DockSide::Top));
            dock.apply(Action::move_panel(panel, above), false, permissions).unwrap();
        }
        set_shown(&mut dock, PanelId::Bookmarks, false).unwrap();
        assert!(!dock.layout().contains(&PanelId::Bookmarks));
        let recorded = dock.hidden().iter().find(|(panel, _)| *panel == PanelId::Bookmarks).and_then(|(_, place)| place.anchor);
        assert_eq!(recorded, Some(PanelId::Pages));
        return_to_rail(&mut dock, PanelId::Pages, DockSide::Start).unwrap();

        set_shown(&mut dock, PanelId::Bookmarks, true).unwrap();
        assert_eq!(dock.layout().panel_state(&PanelId::Bookmarks), PanelState::Front);
        assert_eq!(edge_of(&dock, PanelId::Bookmarks), Some(DockEdge::Start));
        // It joins the rail group where the rail lists it, not at the end of the group.
        let group = dock_columns(&dock, DockEdge::Start)
            .iter()
            .flat_map(|column| &column.groups)
            .find(|group| group.panels.contains(&PanelId::Bookmarks))
            .unwrap();
        let order: Vec<PanelId> = group.panels.iter().copied().filter(|p| SIDE.contains(p)).collect();
        let listed: Vec<PanelId> = SIDE.iter().copied().filter(|p| order.contains(p)).collect();
        assert_eq!(order, listed);
    }

    /// Tools shares no column, so the toolbar cannot take it as a tab when its recorded place is refused (#11520).
    #[test]
    fn tools_closed_above_the_document_reopen() {
        let mut dock = default_workspace(DockSide::End);
        let above = Target::at(PanelId::Document, DockPlacement::Edge(DockSide::Top));
        dock.apply(Action::move_panel(PanelId::Tools, above), false, permissions).unwrap();
        set_shown(&mut dock, PanelId::Tools, false).unwrap();
        set_shown(&mut dock, PanelId::Tools, true).unwrap();
        assert_eq!(dock.layout().panel_state(&PanelId::Tools), PanelState::Front);
    }

    #[test]
    fn close_tab_group_on_a_split_returns_every_side_panel_to_the_rail() {
        let mut workspace = default_workspace(DockSide::Start);
        let above = Target::at(PanelId::Document, DockPlacement::Edge(DockSide::Bottom));
        workspace.apply(Action::move_panel(PanelId::Bookmarks, above), false, permissions).unwrap();
        let beside = Target::at(PanelId::Bookmarks, DockPlacement::tab(None));
        workspace.apply(Action::move_panel(PanelId::Comments, beside), false, permissions).unwrap();
        assert!(close_in_a_split(&mut workspace, &Action::close_group(PanelId::Bookmarks), DockSide::Start));
        for panel in [PanelId::Bookmarks, PanelId::Comments] {
            assert_eq!(edge_of(&workspace, panel), Some(DockEdge::Start), "{panel:?} stayed in the split");
            assert_eq!(workspace.layout().panel_state(&panel), PanelState::Open, "{panel:?} stayed in front");
        }
    }

    #[test]
    fn closing_a_rail_panel_is_not_a_split_close() {
        let mut workspace = default_workspace(DockSide::Start);
        for action in [Action::close(PanelId::Bookmarks), Action::close_group(PanelId::Bookmarks)] {
            assert!(!close_in_a_split(&mut workspace, &action, DockSide::Start));
        }
    }

    /// A side panel closed from its tab, its group's menu or Close Others keeps every rail icon to reopen it by.
    #[test]
    fn closing_a_side_panel_keeps_the_rail_icons() {
        for close in [Action::close(PanelId::Bookmarks), Action::close_group(PanelId::Bookmarks), Action::close_others(PanelId::Bookmarks)] {
            let mut workspace = default_workspace(DockSide::End);
            set_shown(&mut workspace, PanelId::Bookmarks, true).unwrap();
            if let Some(action) = keep_rail_icons(close.clone()) {
                workspace.apply(action, false, permissions).unwrap();
            }
            assert!(SIDE.iter().all(|panel| workspace.layout().contains(panel)), "{close:?} dropped a rail icon");
        }
    }
}
