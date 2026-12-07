//! Colours as theme files write them, and WCAG 2 contrast.

/// An sRGB colour with straight (unmultiplied) alpha.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba {
    pub const BLACK: Self = Self::rgb(0, 0, 0);
    pub const WHITE: Self = Self::rgb(0xFF, 0xFF, 0xFF);

    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 0xFF }
    }

    pub const fn with_alpha(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    /// Parse `#RRGGBB`, or `#RRGGBBAA` when `alpha` is allowed. Nothing else: no names, no
    /// `rgb()`, no three-digit form, no spaces.
    pub fn parse(text: &str, alpha: bool) -> Result<Self, String> {
        let expected = if alpha { "#RRGGBB or #RRGGBBAA" } else { "#RRGGBB" };
        let bad = || {
            let shown: String = text.chars().take(24).collect();
            let more = if shown.len() < text.len() { "…" } else { "" };
            format!("{shown:?}{more} is not a colour; write {expected} with hex digits 0-9 and A-F")
        };
        let digits = text.strip_prefix('#').ok_or_else(bad)?;
        if !(digits.len() == 6 || alpha && digits.len() == 8) || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(bad());
        }
        // Every byte is an ASCII hex digit, so each two-byte slice is on a char boundary.
        let byte = |at: usize| digits.get(at..at + 2).and_then(|s| u8::from_str_radix(s, 16).ok()).ok_or_else(bad);
        Ok(Self { r: byte(0)?, g: byte(2)?, b: byte(4)?, a: if digits.len() == 8 { byte(6)? } else { 0xFF } })
    }

    /// `#RRGGBB`, or `#RRGGBBAA` when not opaque.
    pub fn hex(self) -> String {
        if self.a == 0xFF {
            format!("#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
        } else {
            format!("#{:02X}{:02X}{:02X}{:02X}", self.r, self.g, self.b, self.a)
        }
    }

    /// WCAG 2 relative luminance of the colour (alpha ignored).
    pub fn luminance(self) -> f32 {
        let lin = |v: u8| {
            let s = f32::from(v) / 255.0;
            if s <= 0.04045 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * lin(self.r) + 0.7152 * lin(self.g) + 0.0722 * lin(self.b)
    }

    /// The colour `t` of the way to `to` in sRGB, alpha kept. `t` outside 0..=1 is clamped.
    pub fn lerp(self, to: Self, t: f32) -> Self {
        let t = if t.is_finite() { t.clamp(0.0, 1.0) } else { 0.0 };
        // Both ends are 0..=255 and t is 0..=1, so the result is too.
        let mix = |a: u8, b: u8| (f32::from(a) + (f32::from(b) - f32::from(a)) * t).round().clamp(0.0, 255.0) as u8;
        Self { r: mix(self.r, to.r), g: mix(self.g, to.g), b: mix(self.b, to.b), a: self.a }
    }
}

/// WCAG 2 contrast ratio of two colours, 1.0 to 21.0 (alpha ignored).
pub fn contrast(a: Rgba, b: Rgba) -> f32 {
    let (x, y) = (a.luminance() + 0.05, b.luminance() + 0.05);
    x.max(y) / x.min(y)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_hex_forms_parse() {
        assert_eq!(Rgba::parse("#1B63E0", false), Ok(Rgba::rgb(0x1B, 0x63, 0xE0)));
        assert_eq!(Rgba::parse("#1b63e0", false), Ok(Rgba::rgb(0x1B, 0x63, 0xE0)));
        assert_eq!(Rgba::parse("#00000022", true), Ok(Rgba::with_alpha(0, 0, 0, 0x22)));
        for bad in
            ["", "#", "#fff", "1B63E0", "#1B63E", "#1B63E00", "#GGGGGG", "red", "rgb(1,2,3)", " #1B63E0", "#1B63E0 ", "#１２３４５６", "#+1B63E"]
        {
            assert!(Rgba::parse(bad, false).is_err(), "{bad:?}");
        }
        assert!(Rgba::parse("#00000022", false).unwrap_err().contains("#RRGGBB"));
        // A long value is not echoed whole.
        assert!(Rgba::parse(&"x".repeat(10_000), false).unwrap_err().len() < 200);
        // Multibyte input never panics on a char boundary.
        assert!(Rgba::parse("#éééééé", true).is_err());
    }

    #[test]
    fn hex_round_trips() {
        for c in [Rgba::rgb(1, 2, 3), Rgba::with_alpha(0, 0, 0, 34), Rgba::WHITE] {
            assert_eq!(Rgba::parse(&c.hex(), true), Ok(c));
        }
    }

    #[test]
    fn contrast_matches_wcag() {
        assert!((contrast(Rgba::BLACK, Rgba::WHITE) - 21.0).abs() < 0.01);
        assert!((contrast(Rgba::WHITE, Rgba::WHITE) - 1.0).abs() < 0.001);
        // #767676 on white is the classic 4.54:1.
        assert!((contrast(Rgba::rgb(0x76, 0x76, 0x76), Rgba::WHITE) - 4.54).abs() < 0.01);
    }

    #[test]
    fn lerp_clamps_and_ignores_nan() {
        assert_eq!(Rgba::BLACK.lerp(Rgba::WHITE, 2.0), Rgba::WHITE);
        assert_eq!(Rgba::BLACK.lerp(Rgba::WHITE, f32::NAN), Rgba::BLACK);
        assert_eq!(Rgba::with_alpha(0, 0, 0, 9).lerp(Rgba::WHITE, 1.0).a, 9);
    }
}
