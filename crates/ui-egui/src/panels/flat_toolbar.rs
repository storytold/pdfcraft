//! The toolbar lying across the top of the pages: its grip at the start of the row, then the tools. Upright it is the
//! dock's floating window, whose grip is on top.

use craft::behavior::{GesturePhase, IconId, Metrics, Sense};
use craft::ui::contract::overlay::{PlacementChange, PlacementKind};
use craft::ui::contract::{
    BodyCx, Common, Component, Container, ContainerProps, Cx, DragBand, HeaderRegion, Mount, NoValue, Outcome, Overlay, Pad, PaintUi, Props as _,
    Role, Show as _, ShowContainer as _, Sizing,
};
use craft::ui::display::Icon;
use craft::ui::docking::{DockSizes, DockWords};
use craft::ui::primitives::IconSpec;
use craft::ui::runtime::env::{Env, Label};
use craft::ui::style::{ComponentStyle, StyleCx, SurfaceKind};
use egui::{Rect, Response, Ui, Vec2};

use crate::PdfCraftApp;

/// The style of the layer: the surface comes from the container.
#[derive(Clone, Debug, Default, PartialEq, ComponentStyle)]
#[non_exhaustive]
pub struct FlatToolbarStyle {
    #[style(metrics)]
    metrics: Metrics,
}

/// What the layer reports: its response, and where a move by its grip ended in this pass.
#[derive(Debug)]
struct FlatToolbarOutput {
    response: Response,
    moved: Option<Rect>,
}

impl Outcome for FlatToolbarOutput {
    type Value = NoValue;

    fn response(&self) -> &Response {
        &self.response
    }
}

/// The layer the toolbar lies in. Its inline header is the grip, whose band moves the layer.
// `unregistered`: it needs the app's tools, so the suite has no sample of it.
#[derive(craft::ui::contract::Component)]
#[component(container, unregistered)]
struct FlatToolbar {
    #[common]
    common: Common,
    #[container]
    props: ContainerProps,
    moved: Option<Rect>,
}

impl FlatToolbar {
    fn new(label: Label, overlay: Overlay) -> Self {
        let props = ContainerProps::new()
            .mount(Mount::Layer(overlay))
            .surface(SurfaceKind::Floating)
            .pad(Pad::None)
            .sizing(Sizing::Content)
            .header(HeaderRegion::new().band(DragBand::Move).inline(true));
        FlatToolbar { common: Common::new(), props, moved: None }.label(label)
    }
}

impl Component for FlatToolbar {
    const ROLE: Role = Role::GROUP;
    const PARTS: bool = false;
    const STOPS: bool = false;
    type Style = FlatToolbarStyle;
    type Output = FlatToolbarOutput;

    fn style(_: &StyleCx<'_>, _: FlatToolbarStyleKey) -> FlatToolbarStyle {
        FlatToolbarStyle::default()
    }

    fn sense(&self) -> Sense {
        Sense::empty()
    }

    fn paint_over(&mut self, ui: &mut PaintUi<'_>, cx: &Cx<'_, Self>) {
        ui.draw().surface_edge(cx.rect, SurfaceKind::Floating);
    }

    fn finish(self, cx: Cx<'_, Self>) -> FlatToolbarOutput {
        FlatToolbarOutput { response: cx.response.clone(), moved: self.moved }
    }
}

impl Container for FlatToolbar {
    /// The grip, at the start of the row.
    fn header(&mut self, ui: &mut Ui, cx: &mut BodyCx<'_>) {
        ui.add_space(Env::of(ui).tokens.space.gap.inline);
        Icon::new(IconSpec::svg(IconId::new("grip"))).label(cx.env.words::<DockWords>().move_window.clone()).show(ui);
    }

    fn placement_changed(&mut self, change: &PlacementChange) {
        if change.kind == PlacementKind::Move && change.phase == GesturePhase::Commit {
            self.moved = Some(change.rect);
        }
    }
}

/// The width of the row of the toolbar's tools.
pub(super) fn tools_width(app: &PdfCraftApp, sizes: &DockSizes) -> f32 {
    crate::hotbar::rail_cells(app).saturating_sub(1) as f32 * sizes.rail_step + sizes.rail_first
}

/// Shows the toolbar with its top left corner at `at`, inside `page`. Returns where it shows, and where the user
/// dropped it in this pass.
pub(super) fn show(app: &mut PdfCraftApp, ui: &mut Ui, at: egui::Pos2, page: Rect, sizes: &DockSizes) -> (Rect, Option<Rect>) {
    let width = tools_width(app, sizes);
    let height = crate::hotbar::measure_rail(app, ui, width);
    // The rail's own square surface ends clear of the layer's round corners.
    let end = Env::of(ui).tokens.space.gap.inline;
    let overlay = Overlay::floating().modeless().movable(true).body_scroll(false).bounds(page).placed_at(at);
    let shown = FlatToolbar::new(tl!("Toolbar").into(), overlay).id_salt("flat-toolbar").show(ui, |ui, _| {
        let rail = ui.allocate_space(Vec2::new(width + end, height)).1;
        let rail = rail.with_max_x(rail.left() + width);
        ui.scope_builder(egui::UiBuilder::new().max_rect(rail), |ui| crate::hotbar::show_rail(app, ui));
    });
    (shown.output.response.rect, shown.output.moved)
}
