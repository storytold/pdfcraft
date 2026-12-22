//! Local Faruma for Dhivehi. Use a fixed list of trusted font locations, never a name or
//! path from a PDF. The UI and the PDF writer use exactly the same bytes for this session.
use std::sync::OnceLock;

pub fn is_thaana(c: char) -> bool {
    matches!(c, '\u{0780}'..='\u{07b1}')
}

pub fn has_thaana(text: &str) -> bool {
    text.chars().any(is_thaana)
}

pub fn thaana_rtl(text: &str) -> bool {
    has_thaana(text) && unicode_bidi::get_base_direction(text) == unicode_bidi::Direction::Rtl
}

pub fn faruma_available() -> bool {
    faruma_bytes().is_some()
}

/// No font is bundled or fetched. A bad explicit selection does not fall back silently.
pub fn faruma_bytes() -> Option<&'static [u8]> {
    static FONT: OnceLock<Option<Vec<u8>>> = OnceLock::new();
    FONT.get_or_init(load).as_deref()
}

#[cfg(target_arch = "wasm32")]
fn load() -> Option<Vec<u8>> {
    None
}

#[cfg(not(target_arch = "wasm32"))]
fn load() -> Option<Vec<u8>> {
    use std::{env, path::PathBuf};
    if env::var_os("PDFCRAFT_SYSTEM_FONTS").is_some_and(|v| v == "0") {
        return None;
    }
    if let Some(path) = env::var_os("PDFCRAFT_FARUMA") {
        let path = PathBuf::from(path);
        return path.is_absolute().then(|| read(&path)).flatten();
    }
    let mut dirs = Vec::new();
    let mut under = |var: &str, suffix: &str| {
        if let Some(root) = env::var_os(var).map(PathBuf::from).filter(|d| d.is_absolute()) {
            dirs.push(root.join(suffix));
        }
    };
    if cfg!(windows) {
        under("LOCALAPPDATA", "Microsoft/Windows/Fonts");
        under("WINDIR", "Fonts");
    } else if cfg!(target_os = "macos") {
        under("HOME", "Library/Fonts");
        dirs.push(PathBuf::from("/Library/Fonts"));
    } else {
        under("XDG_DATA_HOME", "fonts");
        under("HOME", ".local/share/fonts");
        under("HOME", ".fonts");
        dirs.extend(["/usr/local/share/fonts", "/usr/share/fonts/truetype/faruma", "/usr/share/fonts/opentype/faruma"].map(PathBuf::from));
    }
    dirs.iter().find_map(|dir| {
        ["Faruma.otf", "Faruma.ttf", "faruma.otf", "faruma.ttf", "Faruma-Regular.ttf", "Faruma-Regular.otf"]
            .iter()
            .find_map(|name| read(&dir.join(name)))
    })
}

#[cfg(not(target_arch = "wasm32"))]
fn read(path: &std::path::Path) -> Option<Vec<u8>> {
    use std::io::Read;
    const LIMIT: u64 = 16 << 20;
    let meta = path.metadata().ok()?;
    if !meta.is_file() || meta.len() > LIMIT {
        return None;
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path).ok()?.take(LIMIT + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= LIMIT && is_faruma(&bytes)).then_some(bytes)
}

#[cfg(not(target_arch = "wasm32"))]
fn is_faruma(bytes: &[u8]) -> bool {
    use skrifa::{FontRef, MetadataProvider, raw::TableProvider, string::StringId};
    let Ok(font) = FontRef::new(bytes) else { return false };
    // We paint page artwork, never embed a font. Avoid restricted and bitmap-only faces.
    if !font.os2().is_ok_and(|os| os.fs_type() & 0x202 == 0) || font.fvar().is_ok() {
        return false;
    }
    let family = font.localized_strings(StringId::FAMILY_NAME).take(16).any(|name| name.to_string().eq_ignore_ascii_case("Faruma"));
    family && crate::embedding::covers(bytes, "ދިވެހިބަސްމު")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direction_follows_the_first_strong_character() {
        assert!(thaana_rtl("2026 ދިވެހި"));
        assert!(!thaana_rtl("ID ދިވެހި"));
        assert!(!thaana_rtl("שלום"));
    }

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn a_renamed_or_truncated_font_is_not_faruma() {
        assert!(!is_faruma(crate::INTER_REGULAR));
        assert!(!is_faruma(b"OTTO"));
    }
}
