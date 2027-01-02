use super::{DocId, LinkOrigin, PdfCraftApp, PendingLink};
#[cfg(not(target_arch = "wasm32"))]
use super::{OpenRequest, PendingDestination, PendingRemoteLink, open_worker};

impl PdfCraftApp {
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn open_remote_link(&mut self, source: DocId, file: String, destination: pdfcraft_render::RemoteDestination) {
        if self.pending_remote_link.is_some() || self.pending_link.is_some() {
            return;
        }
        let Some(source_doc) = self.session.get(source) else { return };
        let source_path = source_doc.path.clone();
        let path = match pdfcraft_engine::resolve_remote_document_path(source_path.as_deref().map(std::path::Path::new), &file) {
            Ok(path) => path,
            Err(e) => {
                self.notify_fmt("Couldn't follow linked PDF: {reason}", &[("reason", &e.to_string())]);
                return;
            }
        };
        self.pending_remote_link = Some(PendingRemoteLink { source, path, destination });
    }

    /// Take a pending request exactly once. Closing its source invalidates the request.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn resolve_pending_remote_link(&mut self, open: bool) {
        if let Some(pending) = self.pending_remote_link.take()
            && open
            && self.session.get(pending.source).is_some()
        {
            self.open_resolved_remote_link(pending.path, pending.destination);
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn open_resolved_remote_link(&mut self, path: std::path::PathBuf, destination: pdfcraft_render::RemoteDestination) {
        let path = path.to_string_lossy().into_owned();
        let name = std::path::Path::new(&path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.clone());
        // PLAN: `OpenRequest::stamp` becomes `Option<FileStamp>` (pdf-hub-w1, `state.rs`)
        let stamp = craft::platform::watch::FileStamp::at(std::path::Path::new(&path));
        self.startup_superseded = true;
        self.schedule_open(OpenRequest {
            name: name.clone(),
            path: Some(path.clone()),
            stamp,
            input: open_worker::Input::RemotePath(std::path::PathBuf::from(path)),
            password: None,
            activate: true,
            after_open: Some(destination),
            recovered: None,
            then: None,
            priority: craft::host::queue::Priority::NEAR,
            target_group: None,
        });
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn open_remote_link(&mut self, _source: DocId, _file: String, _destination: pdfcraft_render::RemoteDestination) {
        self.notify_tr("Local cross-PDF links require the desktop app");
    }

    #[cfg(target_arch = "wasm32")]
    pub fn resolve_pending_remote_link(&mut self, _open: bool) {
        self.pending_remote_link = None;
    }

    /// Follow a link's embedded Go-To action (ISO 32000-2 §12.6.4.4): open the PDF attached to
    /// document `doc` at `source` in a new tab, as the Attachments panel's Open does (from the
    /// document's own bytes: no file is read or written), then go to `destination` in it. A
    /// file that isn't attached there, or isn't a PDF, opens nothing.
    pub(crate) fn open_embedded_link(
        &mut self,
        ctx: &egui::Context,
        doc: DocId,
        source: pdfcraft_render::AttachmentSource,
        destination: pdfcraft_render::RemoteDestination,
    ) {
        let Some(d) = self.session.get(doc) else { return };
        let Some(att) = d.info.attachments.iter().find(|a| a.source == source).cloned() else {
            self.notify_fmt("This PDF uses the unsupported {s} action.", &[("s", "GoToE")]);
            return;
        };
        let bytes = match pdfcraft_render::attachment_data(&d.bytes, d.password.as_deref(), &att) {
            Ok(bytes) => bytes,
            Err(e) => {
                self.notify_fmt("Couldn't read {name}: {e}", &[("name", &att.name), ("e", &e.to_string())]);
                return;
            }
        };
        // "Embedded go-to actions work only for files of Type PDF" (§12.6.4.4). Checked here, as
        // the Attachments panel's Open would turn a picture or text file into a new PDF.
        if !pdfcraft_render::looks_like_pdf(&bytes) {
            self.notify_fmt("{name} isn't a PDF, so the link can't open it.", &[("name", &att.name)]);
            return;
        }
        let before = self.views.len();
        if let Err(e) = self.open_bytes(ctx, &craft::docpath::names::safe_file_name(&att.name, "attachment"), None, bytes) {
            self.notify_fmt("Couldn't open {name}: {e}", &[("name", &att.name), ("e", &e.to_string())]);
            return;
        }
        self.note_attachment_tab(before);
        // An encrypted attachment waits for its password; the destination waits with it.
        match self.password_prompt.as_mut() {
            Some(prompt) => prompt.after_open = Some(destination),
            None => self.apply_remote_destination(destination),
        }
    }

    pub(super) fn apply_remote_destination(&mut self, destination: pdfcraft_render::RemoteDestination) {
        if let Some(index) = self.views.len().checked_sub(1) {
            self.apply_destination_at(index, destination);
        }
    }

    /// Show the named destination `name` that an open looked up with its document (`found`), in the tab it just
    /// opened.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn apply_looked_up_destination(&mut self, name: String, found: Option<(usize, pdfcraft_render::DestView)>) {
        if let Some(index) = self.views.len().checked_sub(1) {
            self.show_destination_at(index, found_destination(found, name), false);
        }
    }

    /// Show `destination` in the tab at `index`: a document just opened from a link or with open
    /// parameters (#3425), or one already open that such a link or launch names. The latest request
    /// for a document wins over a named destination still being looked up.
    pub(super) fn apply_destination_at(&mut self, index: usize, destination: pdfcraft_render::RemoteDestination) {
        self.go_to_destination_at(index, destination, false);
    }

    /// A script's `this.gotoNamedDest(name)` in the tab at `index`: the name is looked up as a
    /// link's is, and a name the document doesn't define is said on the JavaScript console.
    pub(crate) fn script_named_destination(&mut self, index: usize, name: String) {
        self.go_to_destination_at(index, pdfcraft_render::RemoteDestination::Named(name), true);
    }

    /// [`Self::apply_destination_at`], for a script's request when `script`.
    fn go_to_destination_at(&mut self, index: usize, destination: pdfcraft_render::RemoteDestination, script: bool) {
        let Some(key) = self.views.get(index).map(|view| view.view_key()) else { return };
        self.drop_pending_destination(key);
        let destination = match destination {
            pdfcraft_render::RemoteDestination::Named(name) => match self.look_up_named_destination(index, name, script) {
                Some(destination) => destination,
                None => return,
            },
            other => other,
        };
        self.show_destination_at(index, destination, script);
    }

    /// Forget a named destination still being looked up for the view with key `view`, so a later
    /// request to move it (a link, a script's page, scroll or view history) isn't undone when the
    /// lookup finishes. Its job is dropped or cancelled too; an answer already in is ignored, as no
    /// pending lookup matches it.
    pub(crate) fn drop_pending_destination(&mut self, view: u64) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.pending_destinations.retain(|pending| pending.view != view);
            self.named_destinations.reprioritize(|(of, _), priority| (*of != view).then_some(priority));
        }
        #[cfg(target_arch = "wasm32")]
        let _ = view;
    }

    /// [`Self::drop_pending_destination`] in every view of document `id`, whose content was replaced
    /// (a reload, a revert): a name looked up in the old content may be another page in the new.
    pub(crate) fn drop_pending_destinations_in(&mut self, id: DocId) {
        let views: Vec<u64> = self.views.iter().filter(|v| v.id == id).map(|v| v.view_key()).collect();
        for view in views {
            self.drop_pending_destination(view);
        }
    }

    /// Looks `name` up in the document of the tab at `index`. On the desktop the name tree is read off the UI thread:
    /// the lookup is a `named_destinations` job, shown by [`Self::poll_pending_destinations`], and
    /// this answers `None`. Elsewhere it is read here.
    fn look_up_named_destination(&mut self, index: usize, name: String, script: bool) -> Option<pdfcraft_render::RemoteDestination> {
        let view = self.views.get(index)?;
        let doc = self.session.get(view.id)?;
        let (bytes, password) = (doc.bytes.clone(), doc.password.clone());
        #[cfg(not(target_arch = "wasm32"))]
        {
            let (key, moves) = (view.view_key(), view.moves);
            let looked_up = name.clone();
            // One lookup per view: the caller dropped the one before (`drop_pending_destination`).
            self.destination_lookups += 1;
            let lookup = self.destination_lookups;
            self.named_destinations.submit((key, lookup), craft::host::queue::Priority::VISIBLE, move |_| {
                pdfcraft_render::named_destination(bytes, password.as_deref(), &looked_up)
            });
            self.pending_destinations.push(PendingDestination { view: key, lookup, name, script, moves, keep_zoom: false });
            None
        }
        #[cfg(target_arch = "wasm32")]
        {
            // Only a lookup that waits keeps who asked; here the caller still knows.
            let _ = script;
            Some(found_destination(pdfcraft_render::named_destination(bytes, password.as_deref(), &name), name))
        }
    }

    /// Show each named destination whose lookup has finished, in its document's tab.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn poll_pending_destinations(&mut self) {
        while let Some(done) = self.named_destinations.try_recv() {
            let Some(at) = self.pending_destinations.iter().position(|pending| (pending.view, pending.lookup) == done.key) else { continue };
            let pending = self.pending_destinations.remove(at);
            let Some(index) = self.tab_with_key(pending.view) else { continue };
            // A script's request gives way to a move made since (the reader's page or view history
            // command, a link), as it does to a later one of the script's own. A name not found
            // moves nothing, and is still said.
            if !pending.script || done.result.is_none() || self.views[index].moves == pending.moves {
                let kept = pending.keep_zoom.then(|| (self.views[index].fit(), self.views[index].zoom()));
                self.show_destination_at(index, found_destination(done.result, pending.name), pending.script);
                if let Some((fit, zoom)) = kept {
                    self.views[index].keep_zoom_at_destination(fit, zoom);
                }
            }
        }
    }

    /// Show `destination` in the tab at `index`. A named destination still named was not found:
    /// a script's (`script`) is said on the JavaScript console, a link's in a notice.
    fn show_destination_at(&mut self, index: usize, destination: pdfcraft_render::RemoteDestination, script: bool) {
        let Some(view) = self.views.get_mut(index) else { return };
        let Some(doc) = self.session.get(view.id) else { return };
        let warning = match destination {
            pdfcraft_render::RemoteDestination::Default => None,
            pdfcraft_render::RemoteDestination::Named(name) if script => {
                let name = crate::dialogs::shorten_middle(&name, 80);
                self.js_console.log.push(format!("gotoNamedDest: this document has no destination named \"{name}\""));
                None
            }
            pdfcraft_render::RemoteDestination::Named(_) => Some("The linked PDF opened, but its named destination was not applied."),
            pdfcraft_render::RemoteDestination::Page { page, view: dest } if page < doc.info.pages.len() => {
                view.go_to_dest(page, dest, &doc.info);
                None
            }
            pdfcraft_render::RemoteDestination::Page { .. } => Some("The linked PDF opened, but its page destination was out of range."),
        };
        if let Some(warning) = warning {
            self.notify_tr(warning);
        }
    }

    /// Open a web link in the system browser (a new `noopener` tab on the web). Only for
    /// PdfCraft's own links; an address that came from a document goes through
    /// [`Self::request_document_url`]. This runs outside a pass, so the URL waits on
    /// `pending_urls` and the frame opens it through the runtime.
    pub fn open_url(&mut self, url: &str) {
        self.pending_urls.push(url.to_string());
    }

    /// A document asks to open `url` (a link, a button's URI action or `app.launchURL`). Web and
    /// email addresses wait for the user to allow them; anything else is refused with a notice
    /// (#90, #91). While one request is waiting, further ones are dropped, so a script can't
    /// queue up a stream of dialogs.
    pub fn request_document_url(&mut self, url: &str, origin: LinkOrigin) {
        match pdfcraft_engine::links::document_url(url) {
            Ok(url) => {
                if self.pending_link.is_none() && self.pending_remote_link.is_none() {
                    self.pending_link = Some(PendingLink { url, origin });
                }
            }
            Err(e) => {
                use pdfcraft_engine::links::BlockedLink;
                let template = if matches!(e, BlockedLink::MailFile | BlockedLink::MailEncodedWord) {
                    "{who} in this document tried to open an address PdfCraft won't open: {e}."
                } else {
                    "{who} in this document tried to open an address PdfCraft won't open: {e}. Only web (http, https) and email (mailto) links open from documents."
                };
                self.notify_fmt(template, &[("who", tl!(origin.noun())), ("e", &e.to_string())]);
            }
        }
    }

    /// The user's answer to [`Self::pending_link`]: open it, or drop it.
    pub fn resolve_pending_link(&mut self, open: bool) {
        if let Some(p) = self.pending_link.take()
            && open
        {
            self.open_url(&p.url);
        }
    }
}

/// A named destination's lookup result as a destination to show: its page, or the name again when
/// the document doesn't define it, which shows a warning.
fn found_destination(found: Option<(usize, pdfcraft_render::DestView)>, name: String) -> pdfcraft_render::RemoteDestination {
    match found {
        Some((page, view)) => pdfcraft_render::RemoteDestination::Page { page, view },
        None => pdfcraft_render::RemoteDestination::Named(name),
    }
}
