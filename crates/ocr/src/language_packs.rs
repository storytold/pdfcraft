use sha1::{Digest, Sha1};
use std::{fs, io::Write, path::Path, sync::OnceLock, time::Duration};

const REVISION: &str = "87416418657359cb625c412a48b6e1d6d41c29bd";

pub struct Pack {
    pub id: &'static str,
    pub name: &'static str,
    pub model: &'static str,
    bytes: usize,
    blob: &'static str,
}

pub fn catalog() -> &'static [Pack] {
    static PACKS: OnceLock<Vec<Pack>> = OnceLock::new();
    PACKS.get_or_init(|| {
        include_str!("language_packs.tsv")
            .lines()
            .filter_map(|row| {
                let mut f = row.split('\t');
                Some(Pack { id: f.next()?, name: f.next()?, model: f.next()?, bytes: f.next()?.parse().ok()?, blob: f.next()? })
            })
            .collect()
    })
}

/// The pack for a language code, in any letter case.
pub fn pack(id: &str) -> Option<&'static Pack> {
    catalog().iter().find(|p| p.id.eq_ignore_ascii_case(id))
}

/// A single language or an ordered pair of distinct catalog entries.
pub fn argument(choice: &str) -> Option<String> {
    match choice.split_once('+') {
        Some((a, b)) if !a.eq_ignore_ascii_case(b) => Some(format!("{}+{}", pack(a)?.model, pack(b)?.model)),
        Some(_) => None,
        None => Some(pack(choice)?.model.to_owned()),
    }
}

pub fn label(choice: &str) -> String {
    choice.split('+').map(|s| pack(s).map_or(s, |p| p.name)).collect::<Vec<_>>().join(" + ")
}

pub fn installed(dir: &Path, p: &Pack) -> bool {
    dir.join(format!("{}.traineddata", p.model)).is_file()
}

pub fn install(dir: &Path, p: &Pack) -> Result<(), String> {
    let target = dir.join(format!("{}.traineddata", p.model));
    if target.exists() {
        return Err(format!("{} is already installed.", p.name));
    }
    let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(|e| format!("Cannot install into {}: {e}", dir.display()))?;
    let agent = ureq::Agent::config_builder()
        .https_only(true)
        .tls_config(ureq::tls::TlsConfig::builder().root_certs(ureq::tls::RootCerts::PlatformVerifier).build())
        .timeout_global(Some(Duration::from_secs(120)))
        .build()
        .new_agent();
    let url = format!("https://raw.githubusercontent.com/tesseract-ocr/tessdata_fast/{REVISION}/{}.traineddata", p.model);
    let data = agent
        .get(&url)
        .call()
        .map_err(|e| e.to_string())?
        .body_mut()
        .with_config()
        .limit(p.bytes as u64 + 1)
        .read_to_vec()
        .map_err(|e| e.to_string())?;
    if data.len() != p.bytes || !is_downloadable(p, &blob_id(&data)) {
        return Err("Language pack did not match the pinned Tesseract release.".into());
    }
    tmp.write_all(&data).and_then(|()| tmp.as_file().sync_all()).map_err(|e| e.to_string())?;
    tmp.persist_noclobber(target).map_err(|e| e.to_string())?;
    Ok(())
}

/// Git's blob id of `data`, as the catalog names its files.
fn blob_id(data: &[u8]) -> String {
    let mut hash = Sha1::new();
    hash.update(format!("blob {}\0", data.len()));
    hash.update(data);
    hash.finalize().iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Identifies the contents of the installed file of `p`, for [`remove`] and [`is_downloadable`].
pub fn fingerprint(dir: &Path, p: &Pack) -> Result<String, String> {
    fs::read(dir.join(format!("{}.traineddata", p.model))).map(|data| blob_id(&data)).map_err(|e| e.to_string())
}

/// Whether the file with this [`fingerprint`] is the one [`install`] downloads, so that it can be
/// had again after a deletion. Another program's version of the model is not.
pub fn is_downloadable(p: &Pack, fingerprint: &str) -> bool {
    fingerprint == p.blob
}

/// Deletes the installed file of `p`, if it is still the one with this [`fingerprint`]: other
/// programs share Tesseract's folder and may have replaced it since.
pub fn remove(dir: &Path, p: &Pack, expected: &str) -> Result<(), String> {
    if fingerprint(dir, p)? != expected {
        return Err(format!("{}.traineddata has changed, so it was not deleted.", p.model));
    }
    fs::remove_file(dir.join(format!("{}.traineddata", p.model))).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "downloads the official German pack into a temporary directory"]
    fn download_verify_reuse_and_delete_a_real_pack() {
        let dir = tempfile::tempdir().unwrap();
        let german = pack("de").unwrap();
        install(dir.path(), german).unwrap();
        assert!(installed(dir.path(), german));
        assert!(install(dir.path(), german).is_err());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        let id = fingerprint(dir.path(), german).unwrap();
        assert!(is_downloadable(german, &id));
        remove(dir.path(), german, &id).unwrap();
        assert!(!installed(dir.path(), german));
    }
    /// Only the file that was looked at is deleted, not one another program has put in its place.
    #[test]
    fn a_pack_replaced_since_it_was_looked_at_is_not_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let german = pack("de").unwrap();
        let file = dir.path().join("deu.traineddata");
        fs::write(&file, "one version").unwrap();
        let seen = fingerprint(dir.path(), german).unwrap();
        assert!(!is_downloadable(german, &seen), "not the catalog's file");
        fs::write(&file, "two version").unwrap();
        assert!(remove(dir.path(), german, &seen).is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), "two version", "left alone");
        remove(dir.path(), german, &fingerprint(dir.path(), german).unwrap()).unwrap();
        assert!(!installed(dir.path(), german));
    }
    #[test]
    fn catalog_has_unique_models_and_only_valid_pairs_reach_tesseract() {
        let mut ids = std::collections::HashSet::new();
        let mut models = std::collections::HashSet::new();
        for p in catalog() {
            assert!(ids.insert(p.id) && models.insert(p.model));
            assert!(p.model.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'));
            assert!(p.bytes > 0 && p.blob.len() == 40);
        }
        assert_eq!(argument("zh-Hant+ja").as_deref(), Some("chi_tra+jpn"));
        assert_eq!(argument("de+en").as_deref(), Some("deu+eng"));
        for invalid in ["en+en", "en+", "../de", "ja+en+de"] {
            assert!(argument(invalid).is_none())
        }
    }
}
