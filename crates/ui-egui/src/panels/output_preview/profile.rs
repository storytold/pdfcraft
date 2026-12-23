//! The simulation profile a file gives the preview: asking for it, checking it and keeping it on the view.

use std::sync::Arc;

use craft::host::{PickRequest, Picked};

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
    /// Ask for an ICC profile and show the output preview of the view keyed `key` through it.
    pub(crate) fn load_simulation_profile(&mut self, key: u64) {
        let request = PickRequest::open("output.profile").title(tl!("Load simulation profile…")).filter(tl!("ICC profile"), &["icc", "icm"]);
        self.pick_file(request, None, move |app, _, picked| {
            // A file that is too large is turned away before it is read.
            if let Picked::Paths(paths) = &picked
                && let Some(path) = paths.first()
                && let Ok((_, len)) = app.host.files().read_metadata(path)
                && let Err(e) = pdfcraft_render::check_simulation_profile_size(len)
            {
                let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                return app.notify_fmt("Couldn't use {name} as a simulation profile: {e}", &[("name", &name), ("e", &e)]);
            }
            let (name, icc) = match app.read_picked(picked).map(|files| files.into_iter().next()) {
                Ok(Some(file)) => file,
                Ok(None) => return,
                Err((name, e)) => return app.notify_fmt("Couldn't open {name}: {e}", &[("name", &name), ("e", &e)]),
            };
            if let Err(e) = pdfcraft_render::check_simulation_profile(&icc) {
                return app.notify_fmt("Couldn't use {name} as a simulation profile: {e}", &[("name", &name), ("e", &e)]);
            }
            if let Some(view) = app.tab_with_key(key).and_then(|i| app.views.get_mut(i)) {
                view.session.output_preview.set_profile(Some(LoadedProfile { name, icc: icc.into() }));
            }
        });
    }
}
