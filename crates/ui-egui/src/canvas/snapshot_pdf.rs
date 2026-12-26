//! Snapshot area ▸ Save as PDF…: the marked area as a new one-page PDF through
//! `Session::region_pdf`, which leaves nothing of the rest of the page in the file.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use craft::host::{PickRequest, Picked, WriteIntent};
use pdfcraft_engine::EditError;

use crate::PdfCraftApp;

impl PdfCraftApp {
    /// The command: save the area marked in the active tab, or say that none is.
    pub(crate) fn save_marked_area_pdf(&mut self) {
        let Some((index, id)) = self.active_ids() else { return };
        if !self.may_copy(id) {
            return;
        }
        match self.views.get(index).and_then(|v| v.session.area_pick) {
            Some((page, area)) => self.save_area_pdf(index, page, area),
            None => self.notify_tr("Nothing is marked. Choose Take a snapshot, then drag around an area to save"),
        }
    }

    /// Cut `view_rect` (page view points) of `page` out as a PDF, then ask where to save it. A
    /// refusal comes before the dialog, so no one picks a file for nothing.
    pub(crate) fn save_area_pdf(&mut self, index: usize, page: usize, view_rect: [f32; 4]) {
        let Some(id) = self.views.get(index).map(|v| v.id) else { return };
        if !self.may_copy(id) {
            return;
        }
        let cut = self.session.region_pdf(id, page, view_rect.map(f64::from));
        let (bytes, report) = match cut {
            Ok(cut) => cut,
            Err(EditError::NotPermitted(_)) => return self.notify_tr("This document's security settings don't allow saving part of a page"),
            Err(e) => return self.notify_fmt("Couldn't save the area as a PDF: {e}", &[("e", &e.to_string())]),
        };
        let folder = self.session.get(id).and_then(|d| d.path.clone()).and_then(|p| Path::new(&p).parent().map(Path::to_path_buf));
        let stem = self.session.get(id).map_or_else(String::new, |d| d.name.trim_end_matches(".pdf").trim_end_matches(".PDF").to_string());
        let request =
            PickRequest { directory: folder, ..PickRequest::save("snapshot-pdf").file_name(format!("{stem} area.pdf")).filter("PDF", &["pdf"]) };
        let flatten_error = report.flatten_error;
        // Read before the picker opens: the tab may be closed by the time a file is chosen.
        let zone = self.attachment_zone(id).map(<[u8]>::to_vec);
        if self.host.files().browser_saves() {
            // The browser saves through the service's own save, which has no path to check; the
            // host is told this is a new file, not a save of the open one.
            let request = PickRequest { directory: None, save_as: true, ..request };
            self.save_file(request, bytes.to_vec(), move |app, _, picked| app.area_pdf_delivered(&picked, flatten_error.as_deref()));
            return;
        }
        self.pick_first(request, None, move |app, _, path| app.write_area_pdf(&path, &bytes, flatten_error.as_deref(), zone.as_deref()));
    }

    /// Say what the browser's save did with the area.
    fn area_pdf_delivered(&mut self, picked: &Picked, flatten_error: Option<&str>) {
        let (name, downloaded) = match picked {
            Picked::Saved { path, .. } => (path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned()), false),
            Picked::Downloaded(file) => (file.clone(), true),
            Picked::Failed(e) => return self.notify_fmt("Couldn't save the area as a PDF: {e}", &[("e", e)]),
            _ => return,
        };
        match flatten_error {
            None if downloaded => self.notify_fmt("Downloaded {name}", &[("name", &name)]),
            None => self.notify_fmt("Saved the area to {path}", &[("path", &name)]),
            Some(why) if downloaded => self.notify_fmt("Downloaded {name}, but {e}", &[("name", &name), ("e", why)]),
            Some(why) => self.notify_fmt("Saved the area to {path}, but {e}", &[("path", &name), ("e", why)]),
        }
    }

    /// Write the cut to `path` and say what happened. No open document is the target: the area
    /// would replace the whole file, and leave that tab stale.
    fn write_area_pdf(&mut self, path: &Path, bytes: &Arc<Vec<u8>>, flatten_error: Option<&str>, zone: Option<&[u8]>) {
        let shown = path.display().to_string();
        // Read now, not when the picker opened: a Save As meanwhile may have moved a document here.
        let open: Vec<PathBuf> = self.views.iter().filter_map(|v| self.session.get(v.id)?.path.clone()).map(PathBuf::from).collect();
        if open.iter().any(|o| same_file(o, path)) {
            return self.notify_tr("Choose another file: saving over the open document would replace all of it with this area");
        }
        if let Err(e) = self.host.files().write(path, bytes, WriteIntent::SaveAs) {
            return self.notify_fmt("Couldn't write {name}: {e}", &[("name", &shown), ("e", &e.to_string())]);
        }
        // The area of an attachment's tab is as untrusted as the attachment (#7888).
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(zone) = zone {
            Self::mark_written(path, zone);
        }
        #[cfg(target_arch = "wasm32")]
        let _ = zone;
        match flatten_error {
            None => self.notify_fmt("Saved the area to {path}", &[("path", &shown)]),
            Some(why) => self.notify_fmt("Saved the area to {path}, but {e}", &[("path", &shown), ("e", why)]),
        }
    }
}

/// Whether `a` and `b` name one file (links, case and `..` resolved where the files exist).
fn same_file(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

#[cfg(test)]
mod tests {
    use super::same_file;

    #[test]
    fn a_file_is_the_same_file_by_any_spelling_of_its_path() {
        let dir = std::env::temp_dir().join(format!("pdfcraft-same-file-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        let file = dir.join("a.pdf");
        std::fs::write(&file, b"x").unwrap();
        std::fs::write(dir.join("b.pdf"), b"x").unwrap();
        assert!(same_file(&file, &dir.join("sub").join("..").join("a.pdf")));
        assert!(!same_file(&file, &dir.join("b.pdf")));
        assert!(!same_file(&file, &dir.join("new.pdf")), "a file that does not exist yet is another file");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
