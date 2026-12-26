//! Preferences ▸ Middle button: what pressing the middle (wheel) button in a document does (#915, #3895).
//!
//! The gesture itself is the canvas's (`craft::ui::canvas::NavigationOptions::middle_button`) and the page grid's
//! (`PageThumbnails::middle_button`); this is the saved choice that feeds both, on every platform.

/// The user's choice. It replaces the old rule of auto-scroll on Linux and a pan everywhere else.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MiddleButton {
    /// Click to latch auto-scroll, or hold and drag to scroll until the release, as in web browsers and Acrobat
    /// (#915).
    #[default]
    Autoscroll,
    /// Pan the page 1:1 while the button is held, like the Hand tool (#565, #3895).
    Pan,
}

impl MiddleButton {
    pub const ALL: [Self; 2] = [Self::Autoscroll, Self::Pan];

    /// The English label. Lower-cased, it is also the saved and `ui.set middle_button` value.
    pub fn label(self) -> &'static str {
        match self {
            Self::Autoscroll => "Autoscroll",
            Self::Pan => "Pan",
        }
    }

    /// Reads a `ui.set middle_button` value, ignoring case and surrounding space.
    pub fn parse(value: &str) -> Option<Self> {
        let value = value.trim();
        Self::ALL.into_iter().find(|mode| mode.label().eq_ignore_ascii_case(value))
    }

    /// The framework's gesture for this choice.
    pub fn gesture(self) -> craft::behavior::MiddleButton {
        match self {
            Self::Autoscroll => craft::behavior::MiddleButton::AutoScroll,
            Self::Pan => craft::behavior::MiddleButton::Pan,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn autoscroll_is_the_default_on_every_platform() {
        assert_eq!(MiddleButton::default(), MiddleButton::Autoscroll);
        assert_eq!(MiddleButton::default().gesture(), craft::behavior::MiddleButton::AutoScroll);
        assert_eq!(MiddleButton::Pan.gesture(), craft::behavior::MiddleButton::Pan);
    }

    #[test]
    fn parse_reads_the_saved_names_in_any_case() {
        assert_eq!(MiddleButton::parse(" Pan "), Some(MiddleButton::Pan));
        assert_eq!(MiddleButton::parse("AUTOSCROLL"), Some(MiddleButton::Autoscroll));
        assert_eq!(MiddleButton::parse("hand"), None);
        for mode in MiddleButton::ALL {
            let saved = serde_json::to_value(mode).unwrap();
            assert_eq!(saved.as_str(), Some(mode.label().to_ascii_lowercase().as_str()));
            assert_eq!(MiddleButton::parse(saved.as_str().unwrap()), Some(mode));
        }
    }
}
