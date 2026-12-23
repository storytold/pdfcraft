//! The simulation profile a file gives the preview: asking for it, checking it and keeping it on the view.

use std::sync::Arc;

use craft::host::PickRequest;
use pdfcraft_engine::DocId;

use super::OutputPreview;
use crate::PdfCraftApp;

/// A CMYK ICC profile the user loaded, under its file name.
pub(crate) struct LoadedProfile {
    pub(super) name: String,
    pub(super) icc: Arc<[u8]>,
}

impl OutputPreview {
    /// Show the pages through `profile` (or not), separating them again.
    pub(super) fn set_profile(&mut self, profile: Option<LoadedProfile>) {
        self.profile = profile;
        self.release();
    }
}

impl PdfCraftApp {
    /// Ask for an ICC profile and show document `id`'s output preview through it.
    pub(crate) fn load_simulation_profile(&mut self, id: DocId) {
        let request = PickRequest::open("output.profile").title(tl!("Load simulation profile…")).filter(tl!("ICC profile"), &["icc", "icm"]);
        self.pick_file(request, None, move |app, _, picked| {
            let (name, icc) = match app.read_picked(picked).map(|files| files.into_iter().next()) {
                Ok(Some(file)) => file,
                Ok(None) => return,
                Err((name, e)) => return app.notify_fmt("Couldn't open {name}: {e}", &[("name", &name), ("e", &e)]),
            };
            if let Err(e) = pdfcraft_render::check_simulation_profile(&icc) {
                return app.notify_fmt("Couldn't use {name} as a simulation profile: {e}", &[("name", &name), ("e", &e)]);
            }
            if let Some(view) = app.views.iter_mut().find(|v| v.id == id) {
                view.session.output_preview.set_profile(Some(LoadedProfile { name, icc: icc.into() }));
            }
        });
    }
}
