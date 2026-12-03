//! PdfCraft's look over the suite's themes: the sizes every control follows, and the shape each theme takes.

use std::sync::{Arc, OnceLock};

use craft::theme::{AppSizes, ColorToken, GripSeed, Mode, ShapeSeed, SizeValue, ThemeDef, ThemeId};

/// The height of a menu row, a field, a button and a rail button, in points.
const CONTROL_HEIGHT: f32 = 28.0;
/// The width of the navigation rail, in points.
const RAIL_WIDTH: f32 = 56.0;
/// The side of an icon, in points: the same in a bar, a rail, a row and the floating toolbar.
const ICON: f32 = 16.0;
/// The weight of an icon's lines, as a share of its side: a point and a hair at [`ICON`].
const ICON_STROKE: f32 = 0.067;
/// The height of the title bar and of the document tabs that fill it, in points.
const TITLE_BAR: f32 = 36.0;

/// The size tokens PdfCraft sets.
pub(crate) fn sizes() -> &'static Arc<AppSizes> {
    static SIZES: OnceLock<Arc<AppSizes>> = OnceLock::new();
    SIZES.get_or_init(|| {
        let values = [
            ("typography.display.size", 24.0),
            ("typography.display.line_height", 29.0),
            // A menu row, a field and a rail button are one height: the menus stay short enough for a small window,
            // and the buttons the rails draw at the control size (the toolbar's Edit, the view controls) line up with
            // the tools above them.
            ("size.control.md", CONTROL_HEIGHT),
            ("size.rail.button", CONTROL_HEIGHT),
            // The rail is wide enough for a page box that reads "250/300".
            ("size.rail.width", RAIL_WIDTH),
            // Every icon is one size and one weight.
            ("size.icon.md", ICON),
            ("size.icon.lg", ICON),
            ("size.icon.glyph_md", ICON),
            ("stroke.icon", ICON_STROKE),
            // The document tabs fill the title bar, so their names stand on the line of the buttons beside them.
            ("size.bar.title", TITLE_BAR),
            ("size.bar.tab", TITLE_BAR),
            // The mode bar holds a control and its pads, so its row stands in its middle.
            ("size.bar.options", CONTROL_HEIGHT + 16.0),
            // PdfCraft's shapes and type from before the framework port (v0.22.0's `theme.rs`): buttons with 6-point
            // corners rather than pills, windows with 10-point corners, 13-point button labels, 11-point small text
            // and 8 points between neighbouring controls.
            ("radius.button", 6.0),
            ("radius.window", 10.0),
            ("typography.label.size", 13.0),
            ("typography.caption.size", 11.0),
            ("space.gap.item", 8.0),
            // The print preview takes the room beside its settings, so the pager under it is centred on the paper.
            ("size.plot.width", 350.0),
            // Options side by side stand further apart than an option and its own label.
            ("space.gap.row", 8.0),
        ];
        let mut sizes = AppSizes::default();
        sizes.all.extend(values.into_iter().map(|(path, value)| (path.to_owned(), SizeValue::Number(value))));
        Arc::new(sizes)
    })
}

/// The theme PdfCraft opens with.
pub(crate) fn default_theme() -> ThemeId {
    ThemeId::parse("craft.graphite").unwrap_or_else(|_| ThemeId::suite_default())
}

/// The theme called `id` when the suite has it for the light mode, or (`dark`) the dark one.
pub(crate) fn known_theme(id: &str, dark: bool) -> Option<ThemeId> {
    let theme = craft::theme::builtins().iter().find(|theme| theme.id.as_str() == id)?;
    let mode = if dark { Mode::Dark } else { Mode::Light };
    (theme.variants.mode_for(mode) == mode).then(|| theme.id.clone())
}

/// Each theme with PdfCraft's shape, in the suite's order; built once, so the token cache keeps one of each.
fn themes() -> &'static [Arc<ThemeDef>] {
    static THEMES: OnceLock<Vec<Arc<ThemeDef>>> = OnceLock::new();
    THEMES.get_or_init(|| craft::theme::builtins().iter().filter_map(shaped).map(Arc::new).collect())
}

/// The theme `id` with PdfCraft's shape, or the one PdfCraft opens with when the suite has none of that id.
pub(crate) fn theme(id: &ThemeId) -> Option<Arc<ThemeDef>> {
    let named = |id: &ThemeId| themes().iter().find(|theme| theme.id.as_str().strip_prefix("pdfcraft.") == Some(bare(id))).cloned();
    named(id).or_else(|| named(&default_theme()))
}

/// The id without the suite's own prefix, which only its themes may carry.
fn bare(id: &ThemeId) -> &str {
    let id = id.as_str();
    id.strip_prefix(craft::theme::RESERVED_PREFIX).unwrap_or(id)
}

/// `theme` with PdfCraft's shape.
fn shaped(theme: &ThemeDef) -> Option<ThemeDef> {
    let mut theme = theme.clone();
    theme.id = ThemeId::parse(&format!("pdfcraft.{}", bare(&theme.id))).ok()?;
    // The rails are dragged by their bars; a row of ticks on top of each group says nothing more.
    let none = ShapeSeed { radius: None, radius_offset: None, button_radius: None, edge: None, knob: None, wells: None, grip: None };
    let grip = GripSeed { count: Some(1), length: Some(0.0), width: Some(0.0), gap: Some(0.0), ..GripSeed::default() };
    theme.shape = Some(ShapeSeed { grip: Some(grip), ..theme.shape.unwrap_or(none) });
    for pins in [&mut theme.pins.light, &mut theme.pins.dark] {
        pins.refs.insert(ColorToken::LineGrip, ColorToken::SurfacePanel);
        // A column's bar and header are part of its panel, not a band of the page's surround above it.
        if let (Some(surround), Some(panel)) = (pins.get(ColorToken::SurfaceBackground), pins.get(ColorToken::SurfacePanel)) {
            pins.colors.entry(ColorToken::SurfaceCanvas).or_insert(surround);
            pins.colors.insert(ColorToken::SurfaceBackground, panel);
        }
    }
    Some(theme)
}
