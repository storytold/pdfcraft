//! The palette: a light theme with the grey chrome, blue accent and soft corners of the interface
//! this front end takes its look from, and its dark twin.

use cpui::{Color, Theme};

/// The light theme.
pub fn light() -> Theme {
    Theme {
        background: Color::hex(0xf1f3f4),
        surface: Color::hex(0xffffff),
        muted: Color::hex(0xf1f3f4),
        muted_foreground: Color::hex(0x5f6368),
        border: Color::hex(0xdadce0),
        border_strong: Color::hex(0xbdc1c6),
        accent: Color::hex(0x1a73e8),
        accent_hover: Color::hex(0x1b66c9),
        accent_active: Color::hex(0x174ea6),
        accent_foreground: Color::hex(0xffffff),
        // A pale blue for the place a selection or a chosen row keeps.
        secondary: Color::hex(0xe8f0fe),
        secondary_foreground: Color::hex(0x174ea6),
        selection: Color::hex(0xd3e3fd),
        ring: Color::hex(0xa8c7fa),
        tooltip: Color::hex(0x202124),
        tooltip_foreground: Color::hex(0xf8f9fa),
        radius_sm: 6.0,
        radius: 8.0,
        radius_lg: 12.0,
        ..Theme::light()
    }
}

/// The dark theme, with the same shapes and accent.
pub fn dark() -> Theme {
    Theme {
        background: Color::hex(0x202124),
        surface: Color::hex(0x292a2d),
        muted: Color::hex(0x3c4043),
        muted_foreground: Color::hex(0x9aa0a6),
        border: Color::hex(0x3c4043),
        border_strong: Color::hex(0x5f6368),
        accent: Color::hex(0x8ab4f8),
        accent_hover: Color::hex(0xaecbfa),
        accent_active: Color::hex(0xd2e3fc),
        accent_foreground: Color::hex(0x202124),
        secondary: Color::hex(0x394457),
        secondary_foreground: Color::hex(0xd2e3fc),
        selection: Color::hex(0x394457),
        ring: Color::hex(0x8ab4f8),
        radius_sm: 6.0,
        radius: 8.0,
        radius_lg: 12.0,
        ..Theme::dark()
    }
}
