//! Keep a verification run away from the user's own settings, and give it a document.
//!
//! On Linux and the BSDs the desktop app keeps its settings under `$XDG_CONFIG_HOME/pdfcraft`
//! (`apps/pdfcraft/src/settings.rs`), and eframe's older folder, recovery and logs under
//! `$XDG_DATA_HOME`. A run points every XDG base folder into its own scratch folder and seeds
//! `app.ron` there first: with no `app.ron`, the app would copy the user's from the older folder.
//!
//! macOS and Windows don't read the XDG variables (their settings live in the system's own
//! folders), so the runner refuses there rather than touch the user's settings.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

/// Whether this platform's PdfCraft reads its settings from the XDG folders.
pub const XDG_PLATFORM: bool = cfg!(all(unix, not(target_os = "macos")));

/// The environment for one run in `scratch`: every XDG base folder inside it, the installed
/// system font off (published screenshots use only allowed fonts, AGENTS.md §1.4) and no update
/// check reaching the network.
pub fn env(scratch: &Path) -> Vec<(&'static str, PathBuf)> {
    vec![
        ("XDG_CONFIG_HOME", scratch.join("config")),
        ("XDG_DATA_HOME", scratch.join("data")),
        ("XDG_CACHE_HOME", scratch.join("cache")),
        ("XDG_STATE_HOME", scratch.join("state")),
        ("PDFCRAFT_SYSTEM_FONTS", PathBuf::from("0")),
    ]
}

/// The settings a run starts from: no update check (it would reach the network and put a dialog
/// over the screenshots), a neutral author (a fresh install takes the system user's name), and
/// English with the light theme unless a step says otherwise, and no animations (a fade caught
/// half way would make screenshots differ from run to run).
pub fn seed_settings() -> String {
    serde_json::json!({
        "update_check_at_start": false,
        "author": "UI check",
        "language": "en",
        "theme": "Light",
        "animation_effects": "off",
        "recent": [],
    })
    .to_string()
}

/// `app.ron` as eframe stores it: a RON map whose `pdfcraft` value is the settings JSON.
pub fn app_ron(settings_json: &str) -> String {
    // A JSON string literal is a valid RON string literal for this ASCII text.
    format!("{{\n    \"pdfcraft\": {},\n}}\n", serde_json::Value::String(settings_json.to_owned()))
}

/// Make the folders and seed `app.ron` in `scratch`, which must be absolute: the app ignores a
/// relative `XDG_CONFIG_HOME` and would use the user's own settings folder.
pub fn prepare(scratch: &Path) -> Result<()> {
    if !scratch.is_absolute() {
        bail!("the scratch folder {} must be an absolute path", scratch.display());
    }
    if !XDG_PLATFORM {
        bail!(
            "ui-check needs the XDG settings folders to keep a run away from your own settings, and this platform doesn't use them \
             (macOS and Windows keep PdfCraft's settings in system folders). Run it on Linux or a BSD."
        );
    }
    for (name, dir) in env(scratch) {
        if name.starts_with("XDG_") {
            std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        }
    }
    let config = scratch.join("config").join("pdfcraft");
    std::fs::create_dir_all(&config)?;
    std::fs::write(config.join("app.ron"), app_ron(&seed_settings()))?;
    Ok(())
}

/// The user's own settings file, to check it is untouched by a run (Linux and the BSDs).
pub fn real_settings() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::home_dir().map(|h| h.join(".config")))?;
    Some(base.join("pdfcraft").join("app.ron"))
}

/// A file's size and modification time, or `None` when it is missing.
pub fn stamp(path: &Path) -> Option<(u64, Option<std::time::SystemTime>)> {
    std::fs::metadata(path).ok().map(|m| (m.len(), m.modified().ok()))
}

/// A three-page PDF of plain text in the standard Helvetica (not embedded, so it adds no font
/// file), made here so a run needs no network and no committed document.
pub fn fixture_pdf() -> Vec<u8> {
    let pages = [
        ("UI check fixture", "A synthetic document for scripted interface checks."),
        ("Second page", "Nothing here comes from another program or a proprietary font."),
        ("Third page", "The quick brown fox jumps over the lazy dog."),
    ];
    let mut objects: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        String::new(), // the page tree, once the kids are known
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into(),
    ];
    let mut kids = Vec::new();
    for (title, line) in pages {
        let content = format!("BT /F1 24 Tf 72 700 Td ({title}) Tj ET BT /F1 12 Tf 72 670 Td ({line}) Tj ET");
        objects.push(format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()));
        let content_id = objects.len();
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents {content_id} 0 R /Resources << /Font << /F1 3 0 R >> >> >>"
        ));
        kids.push(format!("{} 0 R", objects.len()));
    }
    objects[1] = format!("<< /Type /Pages /Kids [{}] /Count {} >>", kids.join(" "), kids.len());
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, body) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for o in offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1).as_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_xdg_folder_is_inside_the_scratch_folder() {
        let scratch = Path::new("/tmp/run");
        let env = env(scratch);
        for name in ["XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_CACHE_HOME", "XDG_STATE_HOME"] {
            let dir = env.iter().find(|(n, _)| *n == name).map(|(_, d)| d).unwrap();
            assert!(dir.starts_with(scratch), "{name}");
        }
        assert!(env.iter().any(|(n, v)| *n == "PDFCRAFT_SYSTEM_FONTS" && v == Path::new("0")));
    }

    #[test]
    fn the_seeded_settings_turn_off_the_update_check_and_name_no_one() {
        let ron = app_ron(&seed_settings());
        assert!(ron.starts_with("{\n    \"pdfcraft\": \""));
        let inner: String = serde_json::from_str(
            ron.trim().trim_start_matches('{').trim_end_matches('}').trim().trim_end_matches(',').trim_start_matches("\"pdfcraft\":").trim(),
        )
        .unwrap();
        let v: serde_json::Value = serde_json::from_str(&inner).unwrap();
        assert_eq!(v["update_check_at_start"], false);
        assert_eq!(v["author"], "UI check");
        assert_eq!(v["animation_effects"], "off");
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn prepare_seeds_app_ron_in_scratch_only() {
        let scratch = std::env::temp_dir().join(format!("xtask-ui-check-iso-{}", std::process::id()));
        let real = real_settings().and_then(|p| stamp(&p));
        prepare(&scratch).unwrap();
        assert!(scratch.join("config/pdfcraft/app.ron").is_file());
        assert_eq!(real_settings().and_then(|p| stamp(&p)), real, "the user's own settings are untouched");
        std::fs::remove_dir_all(&scratch).unwrap();
    }

    #[test]
    fn a_relative_scratch_folder_is_refused() {
        let e = prepare(Path::new("relative/run")).unwrap_err().to_string();
        assert!(e.contains("absolute") || !XDG_PLATFORM, "{e}");
        assert!(!Path::new("relative/run").exists());
    }

    #[test]
    fn the_fixture_is_a_pdf_lopdf_reads() {
        let doc = lopdf::Document::load_mem(&fixture_pdf()).unwrap();
        assert_eq!(doc.get_pages().len(), 3);
    }
}
