//! The page-text cache under `~/.claude/pdfcraft/<sha256>/`: one file of text per page and an index, so Claude can
//! search a document instead of being sent all of it.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// `$HOME/.claude/pdfcraft`, where caches, pictures and the MCP config live.
pub fn cache_root() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".claude").join("pdfcraft"))
}

/// The lowercase hex SHA-256 of a document's bytes.
pub fn key(bytes: &[u8]) -> String {
    use sha2::{Digest as _, Sha256};
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// What the index says about a document.
pub struct CacheMeta {
    pub path: Option<PathBuf>,
    pub title: String,
    /// (depth, title, 0-based page)
    pub outline: Vec<(usize, String, usize)>,
}

/// The text of every page of a document, read the way a whole-document copy reads it. `None` when `cancel` was set.
pub fn read_page_texts(bytes: Arc<Vec<u8>>, password: Option<Arc<str>>, cancel: &AtomicBool) -> Option<Vec<String>> {
    let config = pdfcraft_render::RenderConfig { password, ..Default::default() };
    let mut renderer = pdfcraft_render::PageRenderer::new(bytes, config);
    let mut pages = Vec::new();
    for page in 0..renderer.page_count() {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let req = pdfcraft_render::RenderRequest { page, kind: pdfcraft_render::RequestKind::Text, tile: None, scale: 1.0, tag: 0, preview: false };
        pages.push(renderer.render(req).text.map(|t| t.text_of(0..t.glyphs.len())).unwrap_or_default());
    }
    Some(pages)
}

fn page_file(page: usize) -> String {
    format!("p{:04}.md", page + 1)
}

/// Writes the page files, then `index.md` last, so a folder with an index is complete.
pub fn write_cache(root: &Path, key: &str, meta: &CacheMeta, pages: &[String]) -> std::io::Result<PathBuf> {
    let dir = root.join(key);
    std::fs::create_dir_all(&dir)?;
    for (i, text) in pages.iter().enumerate() {
        std::fs::write(dir.join(page_file(i)), format!("{}\n", text.trim_end()))?;
    }
    let mut index = format!(
        "# {}\n\nFile: {}\nPages: {}\n\n## Outline\n\n",
        meta.title,
        meta.path.as_ref().map_or_else(|| "(unsaved)".to_owned(), |p| p.display().to_string()),
        pages.len()
    );
    if meta.outline.is_empty() {
        index.push_str("(none)\n");
    }
    for (depth, title, page) in &meta.outline {
        index.push_str(&format!("{}- {title} (page {})\n", "  ".repeat(*depth), page + 1));
    }
    index.push_str("\n## Pages\n\n");
    for (i, text) in pages.iter().enumerate() {
        let note = if text.trim().is_empty() { " (no text)" } else { "" };
        index.push_str(&format!("- page {} → {}{note}\n", i + 1, page_file(i)));
    }
    std::fs::write(dir.join("index.md"), index)?;
    Ok(dir)
}

/// The cache folder of `key`, if it was written completely.
pub fn cached(root: &Path, key: &str) -> Option<PathBuf> {
    let dir = root.join(key);
    dir.join("index.md").is_file().then_some(dir)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::claude::tmp;

    /// A one-page PDF with no content.
    fn minimal_pdf() -> Vec<u8> {
        let objs = [
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>",
            "<< /Type /Page /Parent 2 0 R >>",
        ];
        let mut out = b"%PDF-1.7\n".to_vec();
        let mut offsets = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            offsets.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
        }
        let xref = out.len();
        out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
        for o in offsets {
            out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
        out
    }

    #[test]
    fn a_written_cache_has_an_index_and_a_file_per_page() {
        let root = tmp::dir();
        let meta = CacheMeta { path: None, title: "T".into(), outline: vec![(0, "Intro".into(), 1)] };
        let dir = write_cache(root.path(), "k1", &meta, &["one".into(), String::new(), "three".into()]).unwrap();
        let index = std::fs::read_to_string(dir.join("index.md")).unwrap();
        assert!(index.contains("(unsaved)") && index.contains("Intro") && index.contains("p0002.md") && index.contains("no text"));
        assert_eq!(std::fs::read_to_string(dir.join("p0003.md")).unwrap().trim_end(), "three");
        assert_eq!(cached(root.path(), "k1"), Some(dir));
    }

    #[test]
    fn an_unfinished_cache_is_not_reported() {
        let root = tmp::dir();
        std::fs::create_dir_all(root.path().join("k2")).unwrap();
        std::fs::write(root.path().join("k2/p0001.md"), "x").unwrap();
        assert_eq!(cached(root.path(), "k2"), None);
    }

    #[test]
    fn a_cancelled_read_returns_nothing() {
        let cancel = AtomicBool::new(true);
        assert_eq!(read_page_texts(Arc::new(minimal_pdf()), None, &cancel), None);
    }

    #[test]
    fn an_uncancelled_read_returns_a_string_per_page() {
        let cancel = AtomicBool::new(false);
        assert_eq!(read_page_texts(Arc::new(minimal_pdf()), None, &cancel).map(|p| p.len()), Some(1));
    }

    #[test]
    fn the_key_follows_the_bytes() {
        assert_eq!(key(b"a"), key(b"a"));
        assert_ne!(key(b"a"), key(b"b"));
        assert_eq!(key(b"").len(), 64);
    }
}
