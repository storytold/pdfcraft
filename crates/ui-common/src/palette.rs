//! The interface colours: the built-in Light and Dark palettes and the names a theme file uses
//! for them. The names are the fields of `Tokens` in `pdfcraft-ui-egui`, which builds its
//! tokens from here, so the two cannot drift apart.

use crate::color::Rgba;

/// The built-in palette a theme starts from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Base {
    #[default]
    Light,
    Dark,
}

impl Base {
    pub fn name(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "light" => Some(Self::Light),
            "dark" => Some(Self::Dark),
            _ => None,
        }
    }
}

/// Corner radius of the built-in themes, in points.
pub const DEFAULT_RADIUS: u8 = 6;
/// Largest corner radius a theme may set, in points.
pub const RADIUS_MAX: u8 = 12;

/// Every colour a theme may set, in the order theme files list them. `page_shadow` is the only
/// one that may be translucent (`#RRGGBBAA`).
pub const KEYS: [&str; 20] = [
    "titlebar",
    "chrome",
    "panel",
    "pasteboard",
    "card",
    "border",
    "divider",
    "text",
    "text_muted",
    "text_faint",
    "icon",
    "hover",
    "pressed",
    "selected",
    "accent",
    "accent_text",
    "accent_soft",
    "field",
    "badge_new",
    "page_shadow",
];

/// What each colour is for, as theme documentation and tool schemas describe it.
pub fn describe(key: &str) -> &'static str {
    match key {
        "titlebar" => "title and tab strip",
        "chrome" => "mode bar and toolbars",
        "panel" => "panels and dialogs",
        "pasteboard" => "document area behind the pages",
        "card" => "cards and raised surfaces",
        "border" => "borders of controls",
        "divider" => "lines between sections",
        "text" => "body text",
        "text_muted" => "secondary text",
        "text_faint" => "hints and captions",
        "icon" => "toolbar icons",
        "hover" => "surface under the pointer",
        "pressed" => "surface being pressed",
        "selected" => "selected rows and items",
        "accent" => "primary buttons and focus",
        "accent_text" => "links and accent-coloured text",
        "accent_soft" => "soft accent backgrounds",
        "field" => "text fields",
        "badge_new" => "the New badge",
        "page_shadow" => "shadow around pages (#RRGGBBAA allowed)",
        _ => "",
    }
}

/// Whether `key` may carry an alpha channel.
pub fn allows_alpha(key: &str) -> bool {
    key == "page_shadow"
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    pub titlebar: Rgba,
    pub chrome: Rgba,
    pub panel: Rgba,
    pub pasteboard: Rgba,
    pub card: Rgba,
    pub border: Rgba,
    pub divider: Rgba,
    pub text: Rgba,
    pub text_muted: Rgba,
    pub text_faint: Rgba,
    pub icon: Rgba,
    pub hover: Rgba,
    pub pressed: Rgba,
    pub selected: Rgba,
    pub accent: Rgba,
    pub accent_text: Rgba,
    pub accent_soft: Rgba,
    pub field: Rgba,
    pub badge_new: Rgba,
    pub page_shadow: Rgba,
}

const fn c(r: u8, g: u8, b: u8) -> Rgba {
    Rgba::rgb(r, g, b)
}

impl Palette {
    /// Neutral chrome, white panels, one blue accent.
    pub const LIGHT: Self = Self {
        titlebar: c(0xE9, 0xE9, 0xEB),
        chrome: c(0xFF, 0xFF, 0xFF),
        panel: c(0xFF, 0xFF, 0xFF),
        pasteboard: c(0xF1, 0xF1, 0xF3),
        card: c(0xFF, 0xFF, 0xFF),
        border: c(0xDA, 0xDA, 0xDE),
        divider: c(0xE8, 0xE8, 0xEB),
        text: c(0x22, 0x22, 0x26),
        text_muted: c(0x5E, 0x5E, 0x66),
        text_faint: c(0x6B, 0x6B, 0x73),
        icon: c(0x44, 0x44, 0x4B),
        hover: c(0xF0, 0xF0, 0xF3),
        pressed: c(0xE4, 0xE4, 0xE9),
        selected: c(0xE6, 0xEE, 0xFD),
        accent: c(0x1B, 0x63, 0xE0),
        accent_text: c(0x17, 0x55, 0xC4),
        accent_soft: c(0xE3, 0xEC, 0xFD),
        field: c(0xFF, 0xFF, 0xFF),
        badge_new: c(0x1B, 0x63, 0xE0),
        page_shadow: Rgba::with_alpha(0, 0, 0, 34),
    };

    /// Dark gray chrome; pages stay white.
    pub const DARK: Self = Self {
        titlebar: c(0x1B, 0x1B, 0x1E),
        chrome: c(0x26, 0x26, 0x2A),
        panel: c(0x26, 0x26, 0x2A),
        pasteboard: c(0x19, 0x19, 0x1C),
        card: c(0x2E, 0x2E, 0x33),
        border: c(0x3C, 0x3C, 0x43),
        divider: c(0x33, 0x33, 0x39),
        text: c(0xEC, 0xEC, 0xEF),
        text_muted: c(0xAE, 0xAE, 0xB6),
        text_faint: c(0x97, 0x97, 0x9E),
        icon: c(0xD4, 0xD4, 0xDA),
        hover: c(0x34, 0x34, 0x3A),
        pressed: c(0x3E, 0x3E, 0x45),
        selected: c(0x23, 0x3A, 0x63),
        accent: c(0x4B, 0x8B, 0xF5),
        accent_text: c(0x8C, 0xB6, 0xFA),
        accent_soft: c(0x24, 0x36, 0x57),
        field: c(0x1E, 0x1E, 0x22),
        badge_new: c(0x3D, 0x7D, 0xEE),
        page_shadow: Rgba::with_alpha(0, 0, 0, 120),
    };

    pub fn builtin(base: Base) -> Self {
        match base {
            Base::Light => Self::LIGHT,
            Base::Dark => Self::DARK,
        }
    }

    /// The colour named `key` (one of [`KEYS`]).
    pub fn get(&self, key: &str) -> Option<Rgba> {
        let mut copy = *self;
        copy.slot(key).map(|c| *c)
    }

    /// Set the colour named `key`; false when `key` is not one of [`KEYS`].
    pub fn set(&mut self, key: &str, color: Rgba) -> bool {
        match self.slot(key) {
            Some(slot) => {
                *slot = color;
                true
            }
            None => false,
        }
    }

    fn slot(&mut self, key: &str) -> Option<&mut Rgba> {
        Some(match key {
            "titlebar" => &mut self.titlebar,
            "chrome" => &mut self.chrome,
            "panel" => &mut self.panel,
            "pasteboard" => &mut self.pasteboard,
            "card" => &mut self.card,
            "border" => &mut self.border,
            "divider" => &mut self.divider,
            "text" => &mut self.text,
            "text_muted" => &mut self.text_muted,
            "text_faint" => &mut self.text_faint,
            "icon" => &mut self.icon,
            "hover" => &mut self.hover,
            "pressed" => &mut self.pressed,
            "selected" => &mut self.selected,
            "accent" => &mut self.accent,
            "accent_text" => &mut self.accent_text,
            "accent_soft" => &mut self.accent_soft,
            "field" => &mut self.field,
            "badge_new" => &mut self.badge_new,
            "page_shadow" => &mut self.page_shadow,
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_key_names_a_slot_and_only_those_do() {
        for base in [Base::Light, Base::Dark] {
            let mut p = Palette::builtin(base);
            for key in KEYS {
                assert!(p.get(key).is_some(), "{key}");
                assert!(p.set(key, Rgba::rgb(1, 2, 3)), "{key}");
                assert!(!describe(key).is_empty(), "{key}");
            }
            assert!(p.get("kind").is_none());
            assert!(!p.set("radius", Rgba::BLACK));
        }
    }

    #[test]
    fn only_the_shadow_is_translucent() {
        for base in [Base::Light, Base::Dark] {
            let p = Palette::builtin(base);
            for key in KEYS {
                let opaque = p.get(key).map(|c| c.a == 0xFF);
                assert_eq!(opaque, Some(!allows_alpha(key)), "{key}");
            }
        }
    }
}
