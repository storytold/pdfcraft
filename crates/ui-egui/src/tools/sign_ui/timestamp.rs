//! Use a certificate ▸ Timestamp: a document timestamp from a timestamp authority the user
//! reaches themselves. PdfCraft opens no connection: Create timestamp request saves the RFC 3161
//! request as a file, and Attach timestamp response takes the authority's reply from a file and
//! saves the timestamped document, as signing does.

use std::path::PathBuf;

use craft::host::{PickRequest, Picked};

use crate::PdfCraftApp;

/// The largest reply read from a file: the sign crate refuses anything larger anyway.
const MAX_REPLY: u64 = 4 * 1024 * 1024;

/// The document's file name without its `.pdf`.
fn stem(app: &PdfCraftApp, doc: pdfcraft_engine::DocId) -> String {
    let name = app.session.get(doc).map(|d| d.name.clone()).unwrap_or_default();
    name.trim_end_matches(".pdf").trim_end_matches(".PDF").to_string()
}

/// The folder of the document's file, where its request and timestamped copy are offered.
fn folder(app: &PdfCraftApp, doc: pdfcraft_engine::DocId) -> Option<PathBuf> {
    app.session.get(doc).and_then(|d| d.path.clone()).and_then(|p| std::path::Path::new(&p).parent().map(PathBuf::from))
}

/// A file read whole, if it is no larger than `MAX_REPLY`.
fn read_reply(path: &std::path::Path) -> Result<Vec<u8>, String> {
    use std::io::Read as _;
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    file.take(MAX_REPLY + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_REPLY {
        return Err(tl!("it is larger than a timestamp response can be (4 MB)").to_string());
    }
    Ok(bytes)
}

impl PdfCraftApp {
    /// Timestamp ▸ Create timestamp request…: save the RFC 3161 request for a document timestamp
    /// over the active document as it is.
    pub(crate) fn timestamp_request(&mut self, ctx: &egui::Context) {
        let Some((_, doc)) = self.active_ids() else {
            self.notify_tr("Open a document first");
            return;
        };
        // What is typed in a field is part of the document the request covers, as it is of a
        // signed or saved one (#166). A refused value has said why already.
        if !self.commit_typing_in(ctx, doc) {
            return;
        }
        // Made before the save panel opens, so a document that can't be timestamped says so first.
        let request = match self.session.timestamp_request(doc) {
            Ok(r) => r,
            Err(e) => {
                self.notify_fmt("Couldn't create a timestamp request: {e}", &[("e", &e.to_string())]);
                return;
            }
        };
        let mut pick =
            PickRequest::save("sign.timestamp_request").file_name(format!("{}.tsq", stem(self, doc))).filter(tl!("Timestamp request"), &["tsq"]);
        if let Some(dir) = folder(self, doc) {
            pick = pick.default_directory(dir);
        }
        // The request covers the document as it is now: a pick after an edit is dropped.
        let target = self.pick_target(Some(doc));
        self.pick_first(pick, target, move |app: &mut Self, _: &egui::Context, path: PathBuf| {
            if let Err(e) = craft::atomic::atomic_write(&path, &request) {
                app.notify_fmt("Could not save: {e}", &[("e", &e.to_string())]);
                return;
            }
            app.notify_fmt(
                "Timestamp request saved to {path}. PdfCraft doesn't contact timestamp servers: send the request to your timestamp authority, then choose Timestamp ▸ Attach timestamp response… without changing the document.",
                &[("path", &path.display().to_string())],
            );
        });
    }

    /// Timestamp ▸ Attach timestamp response…: choose the authority's reply, then where the
    /// timestamped document is saved.
    pub(crate) fn timestamp_attach(&mut self) {
        let Some((_, doc)) = self.active_ids() else {
            self.notify_tr("Open a document first");
            return;
        };
        let pick = PickRequest::open("sign.timestamp_reply")
            .title(tl!("Choose the timestamp response"))
            .filter(tl!("Timestamp response"), &["tsr", "der", "p7s"]);
        let target = self.pick_target(Some(doc));
        self.pick_file(pick, target, move |app: &mut Self, ctx: &egui::Context, picked: Picked| {
            let reply = match picked {
                Picked::Paths(paths) => {
                    let Some(path) = paths.into_iter().next() else { return };
                    match read_reply(&path) {
                        Ok(bytes) => bytes,
                        Err(e) => {
                            app.notify_fmt("Couldn't read {name}: {e}", &[("name", &path.display().to_string()), ("e", &e)]);
                            return;
                        }
                    }
                }
                Picked::Contents(files) => match files.into_iter().next() {
                    Some((_, bytes)) => bytes,
                    None => return,
                },
                _ => return,
            };
            app.attach_timestamp_reply(ctx, doc, reply);
        });
    }

    /// Check `reply` against the document, then ask where to save the timestamped copy.
    fn attach_timestamp_reply(&mut self, ctx: &egui::Context, doc: pdfcraft_engine::DocId, reply: Vec<u8>) {
        // Text typed since the request was made changes the document, and the reply is then
        // refused below as made for the document before it changed, instead of the typed text
        // being left out of the timestamped copy.
        if !self.commit_typing_in(ctx, doc) {
            return;
        }
        // Checked before the save panel opens, so a reply for another file is said at once.
        let stamped = match self.session.attach_timestamp(doc, &reply) {
            Ok(s) => s,
            Err(e) => {
                self.notify_fmt("Couldn't attach the timestamp: {e}", &[("e", &e.to_string())]);
                return;
            }
        };
        let mut pick =
            PickRequest::save(crate::FilePurpose::SignedCopy.key()).file_name(format!("{}_timestamped.pdf", stem(self, doc))).filter("PDF", &["pdf"]);
        if let Some(dir) = folder(self, doc) {
            pick = pick.default_directory(dir);
        }
        let target = self.pick_target(Some(doc));
        self.pick_first(pick, target, move |app: &mut Self, _: &egui::Context, path: PathBuf| {
            if let Err(e) = craft::atomic::atomic_write(&path, stamped.as_slice()) {
                app.notify_fmt("Could not save: {e}", &[("e", &e.to_string())]);
                return;
            }
            // Our own write is not a change on disk to reload (#431).
            #[cfg(not(target_arch = "wasm32"))]
            app.watch.known_now(doc, &path);
            if let Err(e) = app.session.mark_signed(doc, stamped, Some(path.to_string_lossy().into_owned())) {
                app.notify_fmt("Could not save: {e}", &[("e", &e.to_string())]);
                return;
            }
            // The timestamped file holds the applied redactions: the next Save writes in place.
            app.clear_redaction_counts(doc);
            #[cfg(target_os = "macos")]
            crate::macos_association::repair(&path);
            if let Some(view) = app.views.iter_mut().find(|v| v.id == doc) {
                view.invalidate_content();
            }
            app.set_right(Some(crate::RightPanel::Signatures));
            app.notify_fmt("Timestamped and saved to {path}", &[("path", &path.display().to_string())]);
        });
    }
}
