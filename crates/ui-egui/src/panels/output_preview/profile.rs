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
            let refused = |app: &mut PdfCraftApp, name: &str, e: &str| {
                app.notify_fmt("Couldn't use {name} as a simulation profile: {e}", &[("name", name), ("e", e)]);
            };
            let (name, icc) = if let Picked::Paths(paths) = &picked {
                let Some(path) = paths.first() else { return };
                let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                // The host says whether the path may be read; anything but a regular file of an
                // accepted size is turned away before it is opened.
                let len = match app.host.files().read_metadata(path) {
                    Ok((true, len)) => len,
                    Ok((false, _)) => return refused(app, &name, "not a regular file"),
                    Err(e) => return app.notify_fmt("Couldn't open {name}: {e}", &[("name", &name), ("e", &e.to_string())]),
                };
                if let Err(e) = pdfcraft_render::check_simulation_profile_size(len) {
                    return refused(app, &name, &e);
                }
                match read_capped(path) {
                    Ok(icc) => (name, icc),
                    Err(e) => return app.notify_fmt("Couldn't open {name}: {e}", &[("name", &name), ("e", &e.to_string())]),
                }
            } else {
                match app.read_picked(picked).map(|files| files.into_iter().next()) {
                    Ok(Some(file)) => file,
                    Ok(None) => return,
                    Err((name, e)) => return app.notify_fmt("Couldn't open {name}: {e}", &[("name", &name), ("e", &e)]),
                }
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

/// The file's bytes, at most one past the largest accepted profile, so a file that grew after its
/// size was read is still refused without being read whole.
fn read_capped(path: &std::path::Path) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let mut bytes = Vec::new();
    std::fs::File::open(path)?.take(pdfcraft_render::MAX_PROFILE_BYTES as u64 + 1).read_to_end(&mut bytes)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_capped_stops_one_byte_past_the_limit() {
        let path = std::env::temp_dir().join(format!("pdfcraft-capped-read-{}.icc", std::process::id()));
        std::fs::write(&path, vec![0u8; pdfcraft_render::MAX_PROFILE_BYTES + 1024]).unwrap();
        let read = read_capped(&path);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(read.unwrap().len(), pdfcraft_render::MAX_PROFILE_BYTES + 1);
    }
}
