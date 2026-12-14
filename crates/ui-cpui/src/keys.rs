//! The keyboard: the engine's command registry holds every shortcut, and this maps its key names
//! onto cpui's so a key press runs the same command the menu shows.

use cpui::{Key, KeyCode, Shortcut, Ui};
use pdfcraft_engine::commands::{self, CommandSpec};

/// The cpui key a registry key name stands for. Letters are lower-cased, as cpui reports the
/// character without Shift.
pub fn key_code(name: &str) -> Option<KeyCode> {
    let named = match name {
        "Up" => Some(Key::Up),
        "Down" => Some(Key::Down),
        "Left" => Some(Key::Left),
        "Right" => Some(Key::Right),
        "Home" => Some(Key::Home),
        "End" => Some(Key::End),
        "PageUp" => Some(Key::PageUp),
        "PageDown" => Some(Key::PageDown),
        "Tab" => Some(Key::Tab),
        "Enter" => Some(Key::Enter),
        "Escape" => Some(Key::Escape),
        "Backspace" => Some(Key::Backspace),
        "Delete" => Some(Key::Delete),
        "Insert" => Some(Key::Insert),
        "Space" => Some(Key::Space),
        "F1" => Some(Key::F1),
        "F2" => Some(Key::F2),
        "F3" => Some(Key::F3),
        "F4" => Some(Key::F4),
        "F5" => Some(Key::F5),
        "F6" => Some(Key::F6),
        "F7" => Some(Key::F7),
        "F8" => Some(Key::F8),
        "F9" => Some(Key::F9),
        "F10" => Some(Key::F10),
        "F11" => Some(Key::F11),
        "F12" => Some(Key::F12),
        _ => None,
    };
    if let Some(key) = named {
        return Some(KeyCode::Named(key));
    }
    // The registry writes the minus sign as a typographic character.
    let name = if name == "\u{2212}" { "-" } else { name };
    let mut chars = name.chars();
    let first = chars.next()?;
    if chars.next().is_some() {
        return None;
    }
    Some(KeyCode::Char(first.to_ascii_lowercase()))
}

/// The cpui shortcut a registry binding stands for on this platform.
pub fn shortcut_of(binding: &commands::Shortcut) -> Option<Shortcut> {
    let key = key_code(binding.key)?;
    let mut out = if binding.command { Shortcut::command(key) } else { Shortcut::new(key) };
    if binding.mac_ctrl {
        out = out.ctrl();
    }
    if binding.shift {
        out = out.shift();
    }
    Some(out)
}

/// The shortcut a command's menu item shows.
pub fn label(spec: &CommandSpec) -> Option<String> {
    spec.shortcut_for(false).map(|binding| binding.label(false))
}

/// The command whose shortcut was pressed this frame. The most specific binding wins, as in the
/// registry: Ctrl+Shift+Z is Redo, not Undo.
pub fn pressed(ui: &Ui<'_>) -> Option<&'static str> {
    let mut best: Option<(usize, &'static str)> = None;
    for spec in commands::COMMANDS {
        let Some(binding) = spec.shortcut_for(false) else { continue };
        let Some(expected) = shortcut_of(&binding) else { continue };
        if !ui.shortcut_pressed(expected) {
            continue;
        }
        let weight = binding.modifier_count();
        if best.is_none_or(|(heaviest, _)| weight > heaviest) {
            best = Some((weight, spec.id));
        }
    }
    if best.is_none() {
        // The zoom keys are written for the key that produces the character, which differs from
        // keyboard to keyboard: Ctrl with = or + zooms in, Ctrl with - zooms out.
        let plus = ui.shortcut_pressed(Shortcut::command('=')) || ui.shortcut_pressed(Shortcut::command('+'));
        let minus = ui.shortcut_pressed(Shortcut::command('-'));
        if plus {
            best = Some((1, "view.zoom.in"));
        } else if minus {
            best = Some((1, "view.zoom.out"));
        }
    }
    best.map(|(_, id)| id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_become_lowercase_characters() {
        assert_eq!(key_code("O"), Some(KeyCode::Char('o')));
        assert_eq!(key_code(","), Some(KeyCode::Char(',')));
        assert_eq!(key_code("\u{2212}"), Some(KeyCode::Char('-')));
        assert_eq!(key_code("F11"), Some(KeyCode::Named(Key::F11)));
        assert_eq!(key_code("PageDown"), Some(KeyCode::Named(Key::PageDown)));
        assert_eq!(key_code("Ctrl"), None);
    }

    #[test]
    fn a_binding_becomes_a_cpui_shortcut() {
        let save_as = commands::Shortcut::cmd_shift("S");
        assert_eq!(shortcut_of(&save_as), Some(Shortcut::command('s').shift()));
        let plain = commands::Shortcut { command: false, shift: false, mac_ctrl: false, key: "V" };
        assert_eq!(shortcut_of(&plain), Some(Shortcut::new('v')));
    }

    #[test]
    fn every_bound_command_has_a_key() {
        let missing: Vec<&str> = commands::COMMANDS
            .iter()
            .filter(|spec| spec.shortcut_for(false).is_some_and(|binding| shortcut_of(&binding).is_none()))
            .map(|spec| spec.id)
            .collect();
        assert!(missing.is_empty(), "commands without a cpui key: {missing:?}");
    }
}
