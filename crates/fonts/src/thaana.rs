//! Prefer Faruma, then another installed Unicode Thaana face. Never use a name or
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

struct Face {
    bytes: Vec<u8>,
    family: String,
}

fn selected() -> Option<&'static Face> {
    static FONT: OnceLock<Option<Face>> = OnceLock::new();
    FONT.get_or_init(load).as_ref()
}

pub fn thaana_available() -> bool {
    selected().is_some()
}

/// Shared by the UI, the shaper and the outline writer for the whole session.
pub fn thaana_bytes() -> Option<&'static [u8]> {
    Some(&selected()?.bytes)
}

/// Only a plain family name may enter a rich-text style. Do not copy arbitrary font metadata into XML or CSS.
pub fn thaana_family() -> Option<&'static str> {
    let family = selected()?.family.as_str();
    (!family.is_empty() && family.len() <= 128 && family.chars().all(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))).then_some(family)
}

#[cfg(target_arch = "wasm32")]
fn load() -> Option<Face> {
    None
}

#[cfg(not(target_arch = "wasm32"))]
fn load() -> Option<Face> {
    use craft_font_catalog::{Catalog, Source};
    use std::{env, path::PathBuf};
    if env::var_os("PDFCRAFT_SYSTEM_FONTS").is_some_and(|v| v == "0") {
        return None;
    }
    // An explicit selection is authoritative. Preserve the older Faruma-only override.
    if let Some(path) = env::var_os("PDFCRAFT_THAANA_FONT") {
        return read(&PathBuf::from(path));
    }
    if let Some(path) = env::var_os("PDFCRAFT_FARUMA") {
        return read(&PathBuf::from(path)).filter(|f| f.family.eq_ignore_ascii_case("Faruma"));
    }
    let faces = Catalog::global().faces();
    let mut candidates: Vec<_> =
        faces.iter().filter(|f| f.source == Source::System && f.index == 0 && f.fs_type & 0x202 == 0 && f.path.is_some()).collect();
    // Try common faces first, then check coverage regardless of the family or file name.
    candidates.sort_by_key(|f| (priority(&f.family), f.italic, f.weight_class.unwrap_or(400).abs_diff(400)));
    let mut remaining = 256u64 << 20;
    for path in candidates.iter().filter_map(|f| f.path.as_deref()).take(4096) {
        let Ok(meta) = path.symlink_metadata() else { continue };
        if !meta.is_file() || meta.len() > remaining || meta.len() > LIMIT {
            continue;
        }
        remaining -= meta.len();
        if let Some(face) = read(path) {
            return Some(face);
        }
    }
    None
}

#[cfg(not(target_arch = "wasm32"))]
fn priority(family: &str) -> usize {
    ["Faruma", "Noto Sans Thaana", "MV Boli"].iter().position(|name| family.eq_ignore_ascii_case(name)).unwrap_or(3)
}

#[cfg(not(target_arch = "wasm32"))]
const LIMIT: u64 = 16 << 20;

#[cfg(not(target_arch = "wasm32"))]
fn read(path: &std::path::Path) -> Option<Face> {
    use std::io::Read;
    if !path.is_absolute() {
        return None;
    }
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_file() || meta.len() > LIMIT {
        return None;
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path).ok()?.take(meta.len() + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 != meta.len() {
        return None;
    }
    let family = compatible_family(&bytes)?;
    Some(Face { bytes, family })
}

#[cfg(not(target_arch = "wasm32"))]
fn compatible_family(bytes: &[u8]) -> Option<String> {
    use skrifa::{FontRef, MetadataProvider, raw::TableProvider, string::StringId};
    let font = FontRef::new(bytes).ok()?;
    // Only draw scalable outlines. Reject restricted and bitmap-only faces.
    if font.os2().ok()?.fs_type() & 0x202 != 0 {
        return None;
    }
    let map = font.charmap();
    let outlines = font.outline_glyphs();
    for c in "ދިވެހިބަސްމު".chars() {
        let glyph = map.map(c).filter(|id| id.to_u32() != 0)?;
        outlines.get(glyph)?;
    }
    let mut names = font.localized_strings(StringId::FAMILY_NAME);
    let first = names.next()?.to_string();
    Some(if names.take(15).any(|s| s.to_string().eq_ignore_ascii_case("Faruma")) { "Faruma".into() } else { first })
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
    fn dhivehi_selection_prefers_faruma_and_rejects_unusable_faces() {
        assert!(priority("Faruma") < priority("Noto Sans Thaana"));
        assert!(priority("Faruma") < priority("Other"));
        assert!(compatible_family(crate::INTER_REGULAR).is_none());
        assert!(compatible_family(b"OTTO").is_none());
        assert!(read(std::path::Path::new("relative.ttf")).is_none());
    }
}
