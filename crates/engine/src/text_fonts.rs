//! Explicit document-font discovery. Interface fallbacks never enter this catalogue.
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct FontFile {
    pub path: PathBuf,
    pub family: String,
    pub face: String,
}

/// The fonts in this platform's font folders, the system's and the user's, as the font catalogue
/// lists them, and in the suite's font store; discovery is performed only on request.
pub fn discover_installed() -> Vec<FontFile> {
    let (dirs, store) = installed_directories();
    discover_with_store(&dirs, store.as_slice(), DEFAULT_BUDGET)
}

/// The installed font file that is exactly `source`.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn find_installed(source: &pdfcraft_edit::loaded_fonts::FontSource) -> Option<Vec<u8>> {
    let (dirs, store) = installed_directories();
    find_file(&dirs, source).or_else(|| find_file(store.as_slice(), source))
}

/// [`directories_in`] this process's environment.
fn installed_directories() -> (Vec<PathBuf>, Option<PathBuf>) {
    let host_data = std::env::var_os("HOST_XDG_DATA_HOME").map(PathBuf::from);
    directories_in(&craft_font_catalog::FontEnv::from_process(), host_data)
}

/// The platform's font folders and, apart from them, the suite's font store for a described
/// environment. `host_data` is `HOST_XDG_DATA_HOME`.
fn directories_in(env: &craft_font_catalog::FontEnv, host_data: Option<PathBuf>) -> (Vec<PathBuf>, Option<PathBuf>) {
    let mut dirs = craft_font_catalog::font_dirs(env);
    let mut store_env = env.clone();
    if env.flatpak && env.font_store.is_none() {
        // In a Flatpak `XDG_DATA_HOME` is the sandbox's private folder; the store the suite shares
        // is the host's, mounted at the host data path.
        store_env.xdg_data_home = host_data.filter(|p| p.is_absolute()).or_else(|| env.home.as_ref().map(|h| h.join(".local/share")));
    }
    let store = craft_font_catalog::font_store_dir(&store_env);
    dirs.retain(|dir| Some(dir) != store.as_ref());
    (dirs, store)
}

const DEFAULT_BUDGET: u64 = 64 << 20;

/// Bounded scan with resolved roots and no descendant symlinks.
/// Only standalone, openly licensed, embeddable faces are listed.
/// The caller controls roots (automation resolves confinement before calling this).
pub fn discover(roots: &[PathBuf]) -> Vec<FontFile> {
    discover_budgeted(roots, DEFAULT_BUDGET)
}

/// Bounded scan with resolved roots and no descendant symlinks. `budget` caps the total
/// size of the fonts listed: a rejected file (unreadable, not openly licensed, a duplicate)
/// does not spend it. Every file read
/// counts against four times the budget, so a folder of unusable fonts cannot stall the scan.
pub fn discover_budgeted(roots: &[PathBuf], budget: u64) -> Vec<FontFile> {
    discover_with_store(roots, &[], budget)
}

/// The store is scanned with limits of its own, so neither it nor the font folders can hide the
/// other by using up the budget, the entry limit or the root limit.
fn discover_with_store(roots: &[PathBuf], store: &[PathBuf], budget: u64) -> Vec<FontFile> {
    let mut files = Vec::new();
    let mut seen_face_content = std::collections::HashSet::new();
    scan(roots, budget, &mut seen_face_content, &mut files);
    scan(store, budget, &mut seen_face_content, &mut files);
    files.sort_by(|a, b| a.face.cmp(&b.face).then(a.path.cmp(&b.path)));
    files
}

fn scan(roots: &[PathBuf], mut budget: u64, seen_face_content: &mut std::collections::HashSet<(String, (usize, u64))>, files: &mut Vec<FontFile>) {
    use std::io::Read;
    // User font directories themselves are often links. Resolve only the explicitly
    // supplied roots; links found below them must not escape an automation read root.
    let mut pending: Vec<_> = roots.iter().take(16).filter_map(|r| r.canonicalize().ok()).map(|r| (r, 0usize)).collect();
    let mut entries = 0usize;
    let mut read_allowance = budget.saturating_mul(4);
    let mut seen = std::collections::HashSet::new();
    while let Some((path, depth)) = pending.pop() {
        if entries >= 4096 || budget == 0 || read_allowance == 0 {
            break;
        }
        entries += 1;
        let Ok(meta) = std::fs::symlink_metadata(&path) else { continue };
        if meta.file_type().is_symlink() || !seen.insert(path.clone()) {
            continue;
        }
        if meta.is_dir() && depth < 4 {
            if let Ok(children) = std::fs::read_dir(&path) {
                let remaining = 4096usize.saturating_sub(entries.saturating_add(pending.len()));
                // Best effort: unreadable entries are skipped and do not count against the entry allowance.
                let mut sorted_children: Vec<_> = children.filter_map(Result::ok).take(remaining).map(|p| p.path()).collect();
                sorted_children.sort();
                pending.extend(sorted_children.into_iter().rev().map(|p| (p, depth + 1)));
            }
        } else if meta.is_file() && meta.len() <= (16 << 20) && font_extension(&path) {
            if meta.len() > budget || meta.len() > read_allowance {
                continue;
            }
            read_allowance = read_allowance.saturating_sub(meta.len());
            let mut bytes = Vec::new();
            let read = std::fs::File::open(&path).and_then(|f| f.take(meta.len().saturating_add(1)).read_to_end(&mut bytes));
            if read.is_err() || bytes.len() != meta.len() as usize {
                continue;
            }
            if pdfcraft_fonts::embedding::validate_document_input(&bytes).is_err() {
                continue;
            }
            if let Ok((family, face)) = pdfcraft_fonts::embedding::names(&bytes) {
                let key = font_content_key(&bytes);
                if seen_face_content.insert((face.clone(), key)) {
                    budget = budget.saturating_sub(meta.len());
                    files.push(FontFile { path, family, face });
                }
            }
        }
    }
}

/// The font file under `roots` that is exactly `source`. Only files of its size are read.
#[cfg(not(target_arch = "wasm32"))]
fn find_file(roots: &[PathBuf], source: &pdfcraft_edit::loaded_fonts::FontSource) -> Option<Vec<u8>> {
    let mut pending: Vec<_> = roots.iter().take(16).filter_map(|r| r.canonicalize().ok()).map(|r| (r, 0usize)).collect();
    let mut entries = 0usize;
    while let Some((path, depth)) = pending.pop() {
        entries += 1;
        if entries > 16_384 {
            return None;
        }
        let Ok(meta) = std::fs::symlink_metadata(&path) else { continue };
        if meta.is_dir() && depth < 4 {
            pending.extend(std::fs::read_dir(&path).into_iter().flatten().filter_map(Result::ok).map(|e| (e.path(), depth + 1)));
        } else if meta.is_file()
            && usize::try_from(meta.len()).is_ok_and(|l| l == source.length)
            && font_extension(&path)
            && let Ok(bytes) = std::fs::read(&path)
            && pdfcraft_edit::loaded_fonts::FontSource::of(&bytes) == *source
        {
            return Some(bytes);
        }
    }
    None
}

fn font_content_key(bytes: &[u8]) -> (usize, u64) {
    use std::hash::{DefaultHasher, Hasher};
    let mut h = DefaultHasher::new();
    h.write(bytes);
    (bytes.len(), h.finish())
}
fn font_extension(path: &Path) -> bool {
    path.extension().and_then(std::ffi::OsStr::to_str).is_some_and(|e| e.eq_ignore_ascii_case("ttf") || e.eq_ignore_ascii_case("otf"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_font_store_is_listed_and_in_a_flatpak_it_is_the_hosts() {
        use craft_font_catalog::{FontEnv, Os};
        let root = std::env::temp_dir().join(format!("pdfcraft-font-store-dirs-{}", std::process::id()));
        let home = root.join("home");
        let private = home.join(".var/app/ai.storyteller.pdfcraft/data");
        let env = FontEnv { os: Os::Unix, root: root.clone(), home: Some(home.clone()), xdg_data_home: Some(private.clone()), ..FontEnv::default() };
        let store = |env: &FontEnv, host: Option<PathBuf>| directories_in(env, host).1;
        assert_eq!(store(&env, None), Some(private.join("craft-fonts")));

        let flatpak = FontEnv { flatpak: true, ..env.clone() };
        assert_eq!(store(&flatpak, None), Some(home.join(".local/share/craft-fonts")));
        assert!(!directories_in(&flatpak, None).0.contains(&private.join("craft-fonts")));
        let host = root.join("host-data");
        assert_eq!(store(&flatpak, Some(host.clone())), Some(host.join("craft-fonts")));
        assert!(!directories_in(&flatpak, Some(host.clone())).0.contains(&private.join("craft-fonts")));
        assert_eq!(store(&flatpak, Some(PathBuf::from("relative"))), Some(home.join(".local/share/craft-fonts")));

        let pinned = root.join("pinned");
        let pinned_env = FontEnv { font_store: Some(pinned.clone()), ..flatpak };
        assert_eq!(store(&pinned_env, Some(host)), Some(pinned));
    }

    #[test]
    fn the_font_store_has_its_own_limits_and_shares_deduplication() {
        let root = std::env::temp_dir().join(format!("pdfcraft-font-store-limits-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let system = root.join("system");
        let store = root.join("store");
        std::fs::create_dir_all(&system).unwrap();
        std::fs::create_dir_all(&store).unwrap();
        let fonts = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts");
        std::fs::copy(fonts.join("Inter-Regular.ttf"), system.join("regular.ttf")).unwrap();
        std::fs::copy(fonts.join("Inter-Regular.ttf"), store.join("01-duplicate.ttf")).unwrap();
        std::fs::copy(fonts.join("Inter-Medium.ttf"), store.join("02-medium.ttf")).unwrap();
        let size = |name: &str| std::fs::metadata(fonts.join(name)).unwrap().len();
        // Room for either face alone, not for both.
        let budget = size("Inter-Regular.ttf").max(size("Inter-Medium.ttf")) + 10;
        // As many folders as one scan takes: the store must not count as another.
        let mut dirs = vec![system.clone()];
        dirs.extend((1..16).map(|i| root.join(format!("absent-{i}"))));
        let found = discover_with_store(&dirs, std::slice::from_ref(&store), budget);
        let faces: Vec<_> = found.iter().map(|f| f.face.clone()).collect();
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(faces, ["Inter-Medium", "Inter-Regular"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_font_root_is_scanned_but_descendant_links_are_not() {
        let root = std::env::temp_dir().join(format!("pdfcraft-font-links-{}", std::process::id()));
        let real = root.join("real");
        std::fs::create_dir_all(&real).unwrap();
        let source = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts/Inter-Regular.ttf");
        std::fs::copy(&source, real.join("regular.ttf")).unwrap();
        let link = root.join("linked");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        std::os::unix::fs::symlink(&real, real.join("cycle")).unwrap();
        std::os::unix::fs::symlink(source.with_file_name("Inter-Medium.ttf"), real.join("escape.ttf")).unwrap();
        let found = discover(&[link]);
        let expected = real.canonicalize().unwrap().join("regular.ttf");
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found.first().unwrap().face, "Inter-Regular");
        assert_eq!(found.first().unwrap().path, expected);
    }

    #[test]
    fn discovery_keeps_all_valid_faces_within_its_scan_budget() {
        let root = std::env::temp_dir().join(format!("pdfcraft-font-count-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let source = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts/Inter-Regular.ttf");
        let bytes = std::fs::read(source).unwrap();
        for id in 0..501u32 {
            let mut font = bytes.clone();
            // Valid standalone fonts with distinct bytes: an unreferenced trailer
            // does not change their tables or embedding licence.
            font.extend_from_slice(&id.to_le_bytes());
            std::fs::write(root.join(format!("font-{id:03}.ttf")), font).unwrap();
        }
        let found = discover_budgeted(std::slice::from_ref(&root), (bytes.len() as u64 + 4) * 501);
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(found.len(), 501, "do not silently discard accepted fonts after sorting");
    }

    #[test]
    fn test_discover_deduplicates_non_adjacent_same_content() {
        let root = std::env::temp_dir().join(format!("pdfcraft-font-dedup-test-{}", std::process::id()));
        let dir_a = root.join("a");
        let dir_b = root.join("b");
        let dir_c = root.join("c");
        let _ = std::fs::create_dir_all(&dir_a);
        let _ = std::fs::create_dir_all(&dir_b);
        let _ = std::fs::create_dir_all(&dir_c);

        let inter_reg = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts/Inter-Regular.ttf");
        let inter_med = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts/Inter-Medium.ttf");

        if inter_reg.exists() && inter_med.exists() {
            let _ = std::fs::copy(&inter_reg, dir_a.join("FontA.ttf"));
            let _ = std::fs::copy(&inter_med, dir_b.join("FontB.ttf"));
            let _ = std::fs::copy(&inter_reg, dir_c.join("FontC.ttf"));

            let discovered = discover(std::slice::from_ref(&root));
            let _ = std::fs::remove_dir_all(&root);

            assert_eq!(discovered.len(), 2, "identical content in non-adjacent paths is deduplicated");
            let faces: Vec<&str> = discovered.iter().map(|f| f.face.as_str()).collect();
            assert!(faces.contains(&"Inter-Regular"));
            assert!(faces.contains(&"Inter-Medium"));
        } else {
            let _ = std::fs::remove_dir_all(&root);
        }
    }

    #[test]
    fn rejected_fonts_do_not_spend_the_budget_and_the_order_is_deterministic() {
        let root = std::env::temp_dir().join(format!("pdfcraft-font-budget-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();

        let fonts = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts");
        let reg_len = std::fs::metadata(fonts.join("Inter-Regular.ttf")).unwrap().len();
        let med_len = std::fs::metadata(fonts.join("Inter-Medium.ttf")).unwrap().len();

        // An unusable candidate, scanned first (sorted before the real fonts).
        std::fs::write(root.join("00_candidate_invalid.ttf"), vec![0u8; 400_000]).unwrap();
        std::fs::copy(fonts.join("Inter-Regular.ttf"), root.join("01_Inter-Regular.ttf")).unwrap();

        // The budget fits Inter-Regular alone; the rejected file must not use it up first.
        let run1 = discover_budgeted(std::slice::from_ref(&root), reg_len + 10);
        let run2 = discover_budgeted(std::slice::from_ref(&root), reg_len + 10);
        let faces = |run: &[FontFile]| run.iter().map(|f| (f.face.clone(), f.path.clone())).collect::<Vec<_>>();
        assert_eq!(run1.iter().map(|f| f.face.as_str()).collect::<Vec<_>>(), ["Inter-Regular"], "a rejected file spends no budget");
        assert_eq!(faces(&run1), faces(&run2));

        // Accepted fonts do spend it: Inter-Medium no longer fits after Inter-Regular.
        std::fs::copy(fonts.join("Inter-Medium.ttf"), root.join("02_Inter-Medium.ttf")).unwrap();
        let one = discover_budgeted(std::slice::from_ref(&root), reg_len + 10);
        assert_eq!(one.iter().map(|f| f.face.as_str()).collect::<Vec<_>>(), ["Inter-Regular"]);
        let both = discover_budgeted(std::slice::from_ref(&root), reg_len + med_len);
        assert_eq!(both.len(), 2);

        // Reading stops at four times the budget, whatever was rejected.
        for i in 0..4 {
            std::fs::write(root.join(format!("00_unusable_{i}.ttf")), vec![0u8; reg_len as usize]).unwrap();
        }
        let capped = discover_budgeted(std::slice::from_ref(&root), reg_len + 10);
        let _ = std::fs::remove_dir_all(&root);
        assert!(capped.is_empty(), "the read allowance ends the scan before the real fonts");
    }
}
