//! Edit a PDF ▸ Add SVG drawing and Edit ▸ Pages ▸ Insert SVG as page: pick a `.svg` or `.svgz` file
//! and hand it to the engine's `PlaceSvg` and `InsertSvgPage` edits, one undo step each.

use craft::host::{PickRequest, Picked};
use pdfcraft_engine::{Edit, SvgFeature, SvgImportNotes};

use crate::{PdfCraftApp, i18n};

/// The most a picked drawing may weigh: the importer's own limit, so a file is refused here as
/// "too large" rather than read in full and then called unusable.
#[cfg(not(target_arch = "wasm32"))]
const MAX_SVG_FILE_BYTES: u64 = pdfcraft_engine::SVG_MAX_INPUT_BYTES as u64;

/// What a pick is for.
#[derive(Clone, Copy)]
enum Use {
    /// Drawn on the current page.
    OnPage,
    /// A page of its own, after the selected pages.
    AsPage,
}

impl PdfCraftApp {
    /// Edit a PDF ▸ Add content ▸ SVG drawing: pick a file and draw it in the middle of the
    /// current page.
    pub fn add_svg_dialog(&mut self) {
        self.pick_svg(tl!("Choose an SVG drawing"), Use::OnPage);
    }

    /// Edit ▸ Pages ▸ Insert SVG as page: pick a file and add a page the size of the drawing after
    /// the selected pages.
    pub fn insert_svg_page_dialog(&mut self) {
        self.pick_svg(tl!("Choose an SVG drawing"), Use::AsPage);
    }

    fn pick_svg(&mut self, title: &str, then: Use) {
        if self.active.is_none() {
            self.notify_tr("Open a document first");
            return;
        }
        let key = match then {
            Use::OnPage => "svg.add",
            Use::AsPage => "svg.insert",
        };
        let request = PickRequest::open(key).title(title).filter(tl!("SVG drawings"), &["svg", "svgz"]);
        // A pick that arrives after the document changed is refused; the page is read when it
        // arrives.
        let target = self.pick_target(self.active_ids().map(|(_, id)| id));
        self.pick_file(request, target, move |app, ctx, picked| match picked {
            #[cfg(not(target_arch = "wasm32"))]
            Picked::Paths(paths) => {
                if let Some(path) = paths.first() {
                    app.use_picked_svg(ctx, then, read_svg(path));
                }
            }
            Picked::Contents(files) => {
                if let Some(file) = files.into_iter().next() {
                    app.use_picked_svg(ctx, then, Ok(file));
                }
            }
            _ => {}
        });
    }

    /// Use a picked drawing, or say why it could not be read.
    fn use_picked_svg(&mut self, ctx: &egui::Context, then: Use, file: Result<(String, Vec<u8>), String>) {
        match file {
            Ok((name, bytes)) => self.use_svg(ctx, then, name, bytes),
            Err(message) => self.notify(message),
        }
    }

    /// Apply `edit` to document `id`; an SVG edit keeps what the importer left out in
    /// `last_svg`, for [`Self::use_svg`] to say.
    pub(crate) fn apply_in_session(&mut self, id: pdfcraft_engine::DocId, edit: &Edit) -> Result<(), pdfcraft_engine::EditError> {
        self.last_svg = None;
        let placed = match edit {
            Edit::PlaceSvg { page, rect, name, bytes } => self.session.place_svg(id, *page, *rect, name.clone(), bytes.clone())?,
            Edit::InsertSvgPage { at, name, bytes } => self.session.insert_svg_page(id, *at, name.clone(), bytes.clone())?,
            _ => return self.session.apply(id, edit.clone()),
        };
        self.last_svg = Some(placed);
        Ok(())
    }

    /// Draw or insert the picked file, and say what of it was left out.
    fn use_svg(&mut self, ctx: &egui::Context, then: Use, name: String, bytes: Vec<u8>) {
        if bytes.is_empty() {
            self.notify_fmt("{name} is empty, so there is no drawing to add.", &[("name", &name)]);
            return;
        }
        let Some(view) = self.active.and_then(|i| self.views.get(i)) else { return };
        let bytes = std::sync::Arc::new(bytes);
        let (page, edit) = match then {
            Use::OnPage => (view.current(), Edit::PlaceSvg { page: view.current(), rect: None, name: name.clone(), bytes }),
            Use::AsPage => {
                let after = view.target_pages().last().map_or(0, |p| p + 1);
                (after, Edit::InsertSvgPage { at: after, name: name.clone(), bytes })
            }
        };
        if !self.apply_edit(ctx, edit) {
            return;
        }
        let notes = self.last_svg.take().map(|p| p.notes).unwrap_or_default();
        let page = (page + 1).to_string();
        let said = match then {
            Use::OnPage => i18n::fmt(tl!("Added {name} to page {page}."), &[("name", &name), ("page", &page)]),
            Use::AsPage => i18n::fmt(tl!("Added {name} as page {page}."), &[("name", &name), ("page", &page)]),
        };
        self.notify(match left_out(&notes) {
            Some(rest) => format!("{said} {rest}"),
            None => said,
        });
    }
}

/// What the importer skipped or approximated, in plain words, or `None` when it carried it all.
fn left_out(notes: &SvgImportNotes) -> Option<String> {
    let list = |m: &std::collections::BTreeMap<SvgFeature, usize>| {
        m.iter().map(|(f, n)| format!("{} ({n})", feature_words(*f))).collect::<Vec<_>>().join(", ")
    };
    let mut parts = Vec::new();
    if !notes.skipped.is_empty() {
        parts.push(i18n::fmt(tl!("Not drawn: {list}."), &[("list", &list(&notes.skipped))]));
    }
    if !notes.approximated.is_empty() {
        parts.push(i18n::fmt(tl!("Drawn only approximately: {list}."), &[("list", &list(&notes.approximated))]));
    }
    (!parts.is_empty()).then(|| parts.join(" "))
}

fn feature_words(feature: SvgFeature) -> String {
    match feature {
        SvgFeature::Text => tl!("text").to_string(),
        SvgFeature::Filter => tl!("filters such as blur and shadow").to_string(),
        SvgFeature::ForeignObject => tl!("embedded web content").to_string(),
        SvgFeature::RasterImage => tl!("pictures").to_string(),
        SvgFeature::OtherElement => tl!("animation, scripts and media").to_string(),
        SvgFeature::LuminanceMask => tl!("brightness masks").to_string(),
        SvgFeature::GradientSpread => tl!("repeating gradients").to_string(),
        SvgFeature::MiterClipJoin => tl!("miter-clip line corners").to_string(),
        SvgFeature::NestedPattern => tl!("patterns nested deeper than four levels").to_string(),
        other => other.name().to_string(),
    }
}

/// Read a picked drawing, or say why it can't be.
#[cfg(not(target_arch = "wasm32"))]
fn read_svg(path: &std::path::Path) -> Result<(String, Vec<u8>), String> {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "drawing.svg".into());
    if std::fs::metadata(path).is_ok_and(|m| m.len() > MAX_SVG_FILE_BYTES) {
        return Err(too_large(&name));
    }
    // Read one byte past the cap so a file that grew since the check is still refused.
    let read = std::fs::File::open(path).and_then(|f| {
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(&mut std::io::Read::take(f, MAX_SVG_FILE_BYTES + 1), &mut bytes).map(|_| bytes)
    });
    match read {
        Ok(bytes) if bytes.len() as u64 > MAX_SVG_FILE_BYTES => Err(too_large(&name)),
        Ok(bytes) => Ok((name, bytes)),
        Err(e) => Err(crate::i18n::fmt(tl!("Couldn't read {name}: {e}"), &[("name", &name), ("e", &e.to_string())])),
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn too_large(name: &str) -> String {
    let limit = (MAX_SVG_FILE_BYTES >> 20).to_string();
    crate::i18n::fmt(tl!("{name} is too large to be a drawing (over {limit} MB)."), &[("name", name), ("limit", limit.as_str())])
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn a_file_over_the_importers_limit_is_refused_as_too_large_before_it_is_read() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("big.svg");
        let file = std::fs::File::create(&path).expect("create");
        // Past the importer's limit and under the old 64 MB cap.
        file.set_len(MAX_SVG_FILE_BYTES + (8 << 20)).expect("sparse length");
        let said = read_svg(&path).unwrap_err();
        assert!(said.contains("too large") && said.contains("32 MB"), "{said}");
        let small = dir.path().join("ok.svg");
        std::fs::write(&small, b"<svg/>").expect("write");
        assert!(read_svg(&small).is_ok());
    }
}
