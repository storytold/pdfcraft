//! Autosave and crash recovery.
//!
//! While documents have unsaved changes, their working file is written every
//! `AUTOSAVE_SECS` to a recovery folder in the user's data directory. Each entry is
//! `<key>.pdf` plus `<key>.json` (name, original path, time). Saving, discarding or closing a
//! document removes its entry. At startup the app offers snapshots even when their metadata is
//! missing or damaged; those recover without an original path, so saving asks for a destination.
//!
//! Encrypted documents are stored encrypted (the working file is), so recovery never writes
//! plaintext of a protected document to disk. The web build has no recovery store yet.

use std::path::{Path, PathBuf};

use crate::PdfCraftApp;

/// How often unsaved changes are written to the recovery folder.
pub const AUTOSAVE_SECS: f64 = 60.0;

/// What a recovery entry records next to the PDF bytes.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RecoveryMeta {
    pub key: String,
    pub name: String,
    /// Where the document was saved before (Save writes back there after recovery).
    pub path: Option<String>,
    /// Seconds since the Unix epoch when the snapshot was taken.
    pub saved_at: u64,
    /// The bytes are encrypted; recovering asks for the password.
    pub encrypted: bool,
}

/// The recovery folder.
#[derive(Clone, Debug)]
pub struct RecoveryStore {
    dir: PathBuf,
}

impl RecoveryStore {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    /// `Recovery` in the portable data folder in portable mode ([`crate::portable`]), otherwise
    /// the platform's per-user data folder: `~/Library/Application Support/BDF/Recovery`
    /// (macOS), `%LOCALAPPDATA%\BDF\Recovery` (Windows), or
    /// `$XDG_DATA_HOME/pdfcraft/recovery` / `~/.local/share/pdfcraft/recovery` (others).
    pub fn default_dir() -> Option<PathBuf> {
        if let Some(dir) = crate::portable::data_dir() {
            return Some(dir.join("Recovery"));
        }
        let env = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
        if cfg!(target_os = "macos") {
            env("HOME").map(|h| h.join("Library/Application Support/BDF/Recovery"))
        } else if cfg!(windows) {
            env("LOCALAPPDATA").map(|d| d.join("BDF").join("Recovery"))
        } else {
            env("XDG_DATA_HOME").or_else(|| env("HOME").map(|h| h.join(".local/share"))).map(|d| d.join("pdfcraft/recovery"))
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Write (or replace) an entry. The PDF is written before its metadata, both atomically, so
    /// a listed entry always has complete bytes.
    pub fn write(&self, meta: &RecoveryMeta, bytes: &[u8]) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        crate::editing::write_atomically(&self.dir.join(format!("{}.pdf", meta.key)).to_string_lossy(), bytes)?;
        let json = serde_json::to_vec_pretty(meta).map_err(std::io::Error::other)?;
        crate::editing::write_atomically(&self.dir.join(format!("{}.json", meta.key)).to_string_lossy(), &json)
    }

    pub fn remove(&self, key: &str) {
        let _ = std::fs::remove_file(self.dir.join(format!("{key}.json")));
        let _ = std::fs::remove_file(self.dir.join(format!("{key}.pdf")));
    }

    /// Report removal errors to the caller. Missing files need no action.
    pub(crate) fn remove_checked(&self, key: &str) -> std::io::Result<()> {
        match std::fs::remove_file(self.dir.join(format!("{key}.pdf"))) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        // Sidecars contain no PDF content; a failure here must not hide a successful retirement.
        if let Err(e) = std::fs::remove_file(self.dir.join(format!("{key}.json")))
            && e.kind() != std::io::ErrorKind::NotFound
        {
            log::warn!("couldn't retire recovery metadata: {e}");
        }
        Ok(())
    }

    /// Snapshots, newest first. Listing never removes files; missing metadata uses the file name.
    pub fn list(&self) -> Vec<RecoveryMeta> {
        let Ok(dir) = std::fs::read_dir(&self.dir) else { return Vec::new() };
        let mut out = Vec::new();
        for entry in dir.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("pdf") || !entry.file_type().is_ok_and(|t| t.is_file()) {
                continue;
            }
            let Some(key) = path.file_stem().and_then(|s| s.to_str()) else { continue };
            let meta = std::fs::read(path.with_extension("json"))
                .and_then(|b| serde_json::from_slice::<RecoveryMeta>(&b).map_err(std::io::Error::other))
                .and_then(|m| if m.key == key { Ok(m) } else { Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "snapshot key mismatch")) });
            out.push(meta.unwrap_or_else(|e| {
                log::warn!("recovering snapshot without metadata: {}: {e}", path.display());
                let saved_at = entry
                    .metadata()
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_secs());
                RecoveryMeta {
                    key: key.to_string(),
                    name: format!("{key}.pdf"),
                    path: None,
                    saved_at,
                    // This is only a display hint; opening the PDF still detects encryption.
                    encrypted: false,
                }
            }));
        }
        out.sort_by_key(|m| std::cmp::Reverse(m.saved_at));
        out
    }

    /// Rewrite `meta`'s sidecar when it is missing, unreadable or names another key (a snapshot
    /// recovered without metadata), so damaged metadata doesn't stay behind. The PDF is untouched.
    pub fn repair_meta(&self, meta: &RecoveryMeta) {
        let path = self.dir.join(format!("{}.json", meta.key));
        let readable = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice::<RecoveryMeta>(&b).ok()).is_some_and(|m| m.key == meta.key);
        if readable {
            return;
        }
        let written = serde_json::to_vec_pretty(meta)
            .map_err(std::io::Error::other)
            .and_then(|json| crate::editing::write_atomically(&path.to_string_lossy(), &json));
        if let Err(e) = written {
            log::warn!("couldn't replace recovery metadata {}: {e}", path.display());
        }
    }

    pub fn read(&self, key: &str) -> std::io::Result<Vec<u8>> {
        std::fs::read(self.dir.join(format!("{key}.pdf")))
    }

    /// Remove every entry (clean quit, or "Discard all"), and metadata left without a snapshot.
    pub fn clear(&self) {
        for m in self.list() {
            self.remove(&m.key);
        }
        let Ok(dir) = std::fs::read_dir(&self.dir) else { return };
        for entry in dir.flatten() {
            let path = entry.path();
            // Only sidecars whose PDF is gone: they hold no document content.
            if path.extension().and_then(|e| e.to_str()) == Some("json")
                && entry.file_type().is_ok_and(|t| t.is_file())
                && !path.with_extension("pdf").exists()
            {
                let _ = std::fs::remove_file(&path);
            }
        }
    }
}

fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

impl PdfCraftApp {
    /// Turn on autosave into `store`, and look for documents a previous session left behind.
    pub fn enable_recovery(&mut self, store: RecoveryStore) {
        self.recoverable = store.list();
        if !self.recoverable.is_empty() {
            self.dialog = Some(crate::Dialog::Recovery);
        }
        self.recovery = Some(store);
    }

    /// Write snapshots of documents changed since the last autosave (called periodically).
    pub fn autosave_now(&mut self) {
        let Some(store) = self.recovery.clone() else { return };
        // A document undone back to the content in its file has nothing to recover: withdraw the copy written for the edit.
        for doc in self.session.take_obsolete_recovery() {
            self.forget_recovery(doc);
        }
        for snap in self.session.autosave_snapshots() {
            if let Err(e) = self.write_recovery_snapshot(&store, &snap) {
                log::warn!("autosave failed: {e}");
            }
        }
    }

    fn write_recovery_snapshot(&mut self, store: &RecoveryStore, snap: &pdfcraft_engine::RecoverySnapshot) -> std::io::Result<()> {
        let key = self.recovery_keys.entry(snap.doc).or_insert_with(|| format!("{}-{}-{}", now_secs(), std::process::id(), snap.doc.0)).clone();
        let meta = RecoveryMeta { key, name: snap.name.clone(), path: snap.path.clone(), saved_at: now_secs(), encrypted: snap.encrypted };
        store.write(&meta, &snap.bytes)?;
        self.session.acknowledge_autosave(snap);
        Ok(())
    }

    /// Unacknowledged writes are retried by periodic autosave.
    pub(crate) fn cleanup_recovery(&mut self, doc: pdfcraft_engine::DocId) {
        let Some(store) = self.recovery.clone() else { return };
        if let Some(snap) = self.session.autosave_snapshots().into_iter().find(|s| s.doc == doc)
            && let Err(e) = self.write_recovery_snapshot(&store, &snap)
        {
            log::warn!("Could not refresh recovery after cleanup: {e}");
            if let Some(key) = self.recovery_keys.get(&doc) {
                let _ = store.remove_checked(key);
            }
        }
    }

    /// Drop a document's recovery entry (it was saved, discarded or closed).
    pub(crate) fn forget_recovery(&mut self, doc: pdfcraft_engine::DocId) {
        if let (Some(store), Some(key)) = (&self.recovery, self.recovery_keys.remove(&doc)) {
            store.remove(&key);
        }
    }

    /// Autosave when the interval has passed (called every frame).
    pub(crate) fn autosave_tick(&mut self, now: f64) {
        if self.recovery.is_none() {
            return;
        }
        if now - self.last_autosave >= AUTOSAVE_SECS {
            self.last_autosave = now;
            self.autosave_now();
        }
    }

    /// Reopen recovered documents (`keys`), as unsaved changes at their original paths.
    pub fn recover(&mut self, keys: &[String]) {
        let Some(store) = self.recovery.clone() else { return };
        for key in keys {
            let Some(meta) = self.recoverable.iter().find(|m| &m.key == key).cloned() else { continue };
            #[cfg(not(target_arch = "wasm32"))]
            if self.ctx.is_some() && !self.run_inline {
                self.startup_superseded = true;
                let result = self.schedule_open(crate::OpenRequest {
                    name: meta.name.clone(),
                    path: None,
                    stamp: None,
                    input: crate::open_worker::Input::Recovery(store.clone(), key.clone()),
                    password: None,
                    activate: true,
                    after_open: None,
                    recovered: Some(meta.clone()),
                    then: None,
                });
                if let Err(error) = result {
                    self.notify_fmt("Couldn't recover {name}: {e}", &[("name", &meta.name), ("e", &error)]);
                }
                continue;
            }
            let bytes = match store.read(key) {
                Ok(b) => b,
                Err(e) => {
                    self.notify_fmt("Couldn't recover {name}: {e}", &[("name", &meta.name), ("e", &e.to_string())]);
                    continue;
                }
            };
            match self.open_bytes(&meta.name, None, bytes) {
                Ok(()) if self.password_prompt.is_none() => self.finish_recovery(&meta),
                // Encrypted: the password prompt opens it, and finishes its recovery once it
                // does. The association travels with the prompt, so cancelling it cannot hand
                // this snapshot's path to the next document that is unlocked (#813).
                Ok(()) => {
                    if let Some(prompt) = self.password_prompt.as_mut() {
                        prompt.recovered = Some(meta.clone());
                    }
                }
                Err(e) => self.notify_fmt("Couldn't recover {name}: {e}", &[("name", &meta.name), ("e", &e.to_string())]),
            }
        }
        self.recoverable.retain(|m| !keys.contains(&m.key));
    }

    /// The most recently opened tab came from `meta`: keep its recovery entry and path.
    pub(crate) fn finish_recovery(&mut self, meta: &RecoveryMeta) {
        let Some(id) = self.views.last().map(|v| v.id) else { return };
        self.session.mark_recovered(id, meta.path.clone());
        self.recovery_keys.insert(id, meta.key.clone());
        // A snapshot recovered without readable metadata gets a fresh sidecar now, so the
        // damaged one doesn't linger until the next autosave (or forever, if none comes).
        if let Some(store) = &self.recovery {
            let mut meta = meta.clone();
            if let Some(doc) = self.session.get(id) {
                meta.encrypted = doc.info.encrypted;
            }
            store.repair_meta(&meta);
        }
    }

    /// Delete recovery entries the user chose not to recover.
    pub fn discard_recovered(&mut self, keys: &[String]) {
        if let Some(store) = &self.recovery {
            for k in keys {
                store.remove(k);
            }
        }
        self.recoverable.retain(|m| !keys.contains(&m.key));
    }

    /// Clean shutdown: documents were saved or discarded, so nothing needs recovering.
    pub fn shutdown_recovery(&mut self) {
        if self.first_dirty().is_none()
            && let Some(store) = &self.recovery
        {
            for key in self.recovery_keys.values() {
                store.remove(key);
            }
            self.recovery_keys.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pdfcraft_engine::{Edit, Hidden};
    use std::sync::Arc;

    // Synthetic document for edit history tests.
    fn fixture(encrypted: bool) -> Vec<u8> {
        let body = "BT /F1 12 Tf 15 30 Td (CASE742) Tj ET BT /F1 12 Tf 15 180 Td (Public) Tj ET";
        let content = format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len());
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] /Resources << /Font << /F1 << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> >> >> /Contents 4 0 R /Annots [5 0 R] >>",
            &content,
            "<< /Type /Annot /Subtype /Redact /Rect [5 10 150 60] /P 3 0 R >>",
            "<< /Title (SYNTHETIC SAMPLE) >>",
        ];
        let mut bytes = b"%PDF-1.7\n".to_vec();
        let mut offsets = Vec::new();
        for (i, obj) in objects.iter().enumerate() {
            offsets.push(bytes.len());
            bytes.extend_from_slice(format!("{} 0 obj\n{obj}\nendobj\n", i + 1).as_bytes());
        }
        let xref = bytes.len();
        bytes.extend_from_slice(b"xref\n0 7\n0000000000 65535 f \n");
        for offset in offsets {
            bytes.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        bytes.extend_from_slice(format!("trailer\n<< /Size 7 /Root 1 0 R /Info 6 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
        if encrypted {
            let mut doc = pdfcraft_cos::Document::open(Arc::new(bytes)).unwrap();
            doc.set_encryption(&pdfcraft_cos::NewEncryption {
                algorithm: pdfcraft_cos::Algorithm::Aes256,
                user_password: "test",
                owner_password: "owner",
                permissions: -1,
                encrypt_metadata: true,
                seed: [7; 32],
            })
            .unwrap();
            pdfcraft_cos::write_full(&doc, &Default::default()).unwrap()
        } else {
            bytes
        }
    }

    fn store(tag: &str) -> RecoveryStore {
        let dir = std::env::temp_dir().join(format!("bdf-cleanup-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        RecoveryStore::new(dir)
    }

    fn app(store: Option<&RecoveryStore>, encrypted: bool) -> PdfCraftApp {
        let mut app = PdfCraftApp::new();
        app.run_inline = true;
        app.set_option("language", "en").unwrap();
        if let Some(store) = store {
            app.enable_recovery(store.clone());
        }
        app.open_bytes("synthetic.pdf", None, fixture(encrypted)).unwrap();
        if encrypted {
            app.submit_password(Some("owner".into()));
        }
        assert!(app.apply_edit(Edit::RotatePages { pages: vec![0], degrees: 90 }));
        app.autosave_now();
        app
    }

    #[test]
    fn document_edits_and_restart() {
        for (tag, edit) in [
            ("apply", Edit::ApplyRedactions { pages: None }),
            ("sanitize", Edit::Sanitize),
            ("hidden", Edit::RemoveHidden { which: vec![Hidden::Metadata] }),
        ] {
            for encrypted in [false, true] {
                let store = store(&format!("{tag}-{encrypted}"));
                let mut app = app(Some(&store), encrypted);
                let before = store.read(&store.list()[0].key).unwrap();
                if encrypted && tag == "apply" {
                    assert!(!app.apply_edit(edit.clone()));
                    assert_eq!(store.read(&store.list()[0].key).unwrap(), before);
                    std::fs::remove_dir_all(store.dir()).unwrap();
                    continue;
                }
                assert!(app.apply_edit(edit.clone()), "{tag}: cleanup must succeed");
                if tag == "apply" {
                    check_saved(store.read(&store.list()[0].key).unwrap(), false);
                    app.undo();
                    app.autosave_now();
                    assert_eq!(app.session.get(app.views[0].id).unwrap().redaction_marks(), 1);
                    check_saved(store.read(&store.list()[0].key).unwrap(), true);
                    app.redo();
                    assert_eq!(app.session.get(app.views[0].id).unwrap().redaction_marks(), 0);
                }
                let meta = store.list().remove(0);
                let bytes = store.read(&meta.key).unwrap();
                assert_ne!(bytes, before, "old snapshot must be replaced synchronously");
                assert!(app.session.autosave_snapshots().is_empty(), "successful write acknowledged");
                assert_eq!(meta.encrypted, encrypted);
                if encrypted {
                    assert!(!String::from_utf8_lossy(&bytes).contains("SYNTHETIC SAMPLE"));
                }
                drop(app); // Simulated crash: no shutdown cleanup.
                let mut restarted = PdfCraftApp::new();
                restarted.run_inline = true;
                restarted.enable_recovery(store.clone());
                assert_eq!(restarted.recoverable.len(), 1);
                restarted.recover(&[meta.key]);
                if encrypted {
                    restarted.submit_password(Some("owner".into()));
                }
                let doc = restarted.session.get(restarted.views[0].id).unwrap();
                assert!(doc.dirty);
                if tag == "apply" {
                    assert_eq!(doc.redaction_marks(), 0);
                    check_saved(bytes, false);
                } else {
                    assert!(doc.info_value("Title").is_none());
                }
                std::fs::remove_dir_all(store.dir()).unwrap();
            }
        }
    }

    #[test]
    fn document_edits_with_optional_storage() {
        let store = store("refused");
        let mut app = app(Some(&store), false);
        let meta = store.list().remove(0);
        let before = store.read(&meta.key).unwrap();
        assert!(!app.apply_edit(Edit::ApplyRedactions { pages: Some(vec![]) }));
        assert_eq!(store.read(&meta.key).unwrap(), before);
        let mut disabled = self::app(None, false);
        assert!(disabled.apply_edit(Edit::Sanitize));
        assert!(disabled.recovery_keys.is_empty());
        std::fs::remove_dir_all(store.dir()).unwrap();
    }

    #[test]
    fn autosave_retry_and_metadata_updates() {
        let store = store("write-failure");
        let mut app = app(Some(&store), false);
        let meta = store.list().remove(0);
        let sidecar = store.dir().join(format!("{}.json", meta.key));
        std::fs::remove_file(&sidecar).unwrap();
        std::fs::create_dir(&sidecar).unwrap(); // deterministic disk error, including as root
        assert!(app.apply_edit(Edit::RotatePages { pages: vec![0], degrees: 90 }));
        app.autosave_now();
        assert_eq!(app.session.autosave_snapshots().len(), 1, "metadata failure must not acknowledge");
        assert!(app.apply_edit(Edit::Sanitize), "fallback can retire PDF even when sidecar is blocked");
        assert!(store.list().is_empty(), "restart cannot offer old content");
        assert_eq!(app.session.autosave_snapshots().len(), 1, "failed write still needs retry");
        std::fs::remove_dir(&sidecar).unwrap();
        app.autosave_now();
        assert_eq!(store.list().len(), 1);
        assert!(app.session.autosave_snapshots().is_empty());
        std::fs::remove_dir_all(store.dir()).unwrap();
    }

    #[test]
    fn document_edits_with_storage_errors() {
        let store = store("retire-failure");
        let mut app = app(Some(&store), false);
        let meta = store.list().remove(0);
        let pdf = store.dir().join(format!("{}.pdf", meta.key));
        let before = std::fs::read(&pdf).unwrap();
        std::fs::remove_file(&pdf).unwrap();
        std::fs::create_dir(&pdf).unwrap(); // blocks replacement and checked removal portably
        assert!(!app.apply_edit(Edit::Sanitize));
        assert_eq!(app.recovery_keys.len(), 1, "keep association so retry can retire it");
        assert!(app.session.autosave_snapshots().is_empty());
        assert!(app.session.get(app.views[0].id).unwrap().info_value("Title").is_some());
        std::fs::remove_dir(&pdf).unwrap();
        std::fs::write(&pdf, before).unwrap();
        assert!(app.apply_edit(Edit::Sanitize));
        assert!(app.session.autosave_snapshots().is_empty());
        std::fs::remove_dir_all(store.dir()).unwrap();
    }

    // Check the saved revision.
    fn check_saved(bytes: Vec<u8>, secret: bool) {
        let doc = pdfcraft_cos::Document::open(Arc::new(bytes)).unwrap();
        if !secret {
            assert_eq!(doc.revisions().len(), 1);
        }
        let mut content = Vec::new();
        for (_, o) in doc.scan_objects_checked() {
            if let pdfcraft_cos::Object::Stream(s) = &*o.unwrap() {
                content.extend(s.decoded().unwrap());
            }
        }
        assert_eq!(content.windows(7).any(|w| w == b"CASE742"), secret);
        assert!(content.windows(6).any(|w| w == b"Public"));
    }

    #[test]
    fn document_history_across_restarts() {
        let store = store("history-saves");
        let mut first = app(Some(&store), false);
        assert!(first.apply_edit(Edit::ApplyRedactions { pages: None }));
        drop(first); // Simulate an immediate restart.
        let mut restart = PdfCraftApp::new();
        restart.run_inline = true;
        restart.enable_recovery(store.clone());
        let key = restart.recoverable[0].key.clone();
        check_saved(store.read(&key).unwrap(), false);
        restart.recover(&[key]);
        let id = restart.views[0].id;
        assert_eq!(restart.session.get(id).unwrap().redaction_marks(), 0);
        check_saved(restart.session.save_bytes(id).unwrap().as_ref().clone(), false);
        drop(restart);
        store.clear();
        let mut app = app(Some(&store), false);
        assert!(app.apply_edit(Edit::ApplyRedactions { pages: None }));
        let out = store.dir().with_extension("pdf");
        app.save_override = Some(out.to_string_lossy().into_owned());
        app.undo();
        assert!(app.toast.as_ref().unwrap().0.contains("restored the original content"));
        assert!(app.save_active(crate::SaveTarget::InPlace));
        assert_eq!(app.session.get(app.views[0].id).unwrap().redaction_marks(), 1);
        check_saved(std::fs::read(&out).unwrap(), true);
        app.redo();
        check_saved(store.read(&store.list()[0].key).unwrap(), false);
        assert!(app.save_active(crate::SaveTarget::InPlace));
        check_saved(std::fs::read(&out).unwrap(), false);
        assert!(store.list().is_empty());
        app.undo();
        app.autosave_now();
        check_saved(store.read(&store.list()[0].key).unwrap(), true);
        app.redo();
        assert!(!app.session.get(app.views[0].id).unwrap().dirty);
        assert!(store.list().is_empty(), "Redo back to saved content must withdraw the undone snapshot immediately");
        std::fs::remove_file(out).unwrap();
        std::fs::remove_dir_all(store.dir()).unwrap();
    }
}
