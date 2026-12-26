//! Help ▸ About: the framework's hosted About dialog over the app's info and the baked credits.

use craft::behavior::IconId;
use craft::ui::patterns::form_dialogs::{AboutImage, AboutInfo, AboutLayout, AboutLink, AboutTab, HostedAbout};

use crate::PdfCraftApp;

/// The ArtCraft mark, unmodified (AGENTS.md §1.2); the framework draws it through its SVG picture.
const MARK: &[u8] = include_bytes!("../../../../docs/brand/artcraft-mark.svg");
/// The ArtCraft wordmark for a light theme.
const LOGO: &[u8] = include_bytes!("../../../../docs/brand/artcraft-logo.svg");
/// The ArtCraft wordmark for a dark theme, which the light one would not read on.
const LOGO_WHITE: &[u8] = include_bytes!("../../../../docs/brand/artcraft-logo-white.svg");

/// The address of the About window's Copy button. The framework's link row reports an activated link's
/// address and the app acts on it; this one is no web address, so it is never opened.
const COPY_LINK: &str = "pdfcraft:copy-version-info";

/// What the About tab shows: PdfCraft's name, blurb and version, the ArtCraft brand, and the community links
/// with the Copy version info action after them. `version` is the one the running app gives for itself, so
/// the tab shows the version that Copy version info copies.
fn info(version: Option<&str>) -> AboutInfo {
    let info = AboutInfo::new(
        "PdfCraft",
        tl!("A clean-room, open-source PDF application written in Rust. MIT OR Apache-2.0."),
        pdfcraft_engine::build_info::version_reported(version),
    )
    .mark(AboutImage::svg("ArtCraft", MARK))
    .part_of(AboutImage::svg("ArtCraft", LOGO).dark(LOGO_WHITE))
    .built_with("Rendering: hayro (bootstrap) · UI: egui · Icons: Lucide (ISC) · Fonts: Inter, JetBrains Mono, Dancing Script (OFL)");
    let copy = AboutLink::new(tl!("Copy version info").to_string(), COPY_LINK).icon(IconId::new("copy"));
    info.links(
        pdfcraft_engine::links::LINKS
            .iter()
            .enumerate()
            .map(|(i, l)| {
                let label = if i == 0 { tl!("Join our Discord") } else { tl!(l.label) };
                AboutLink::new(label.to_string(), l.url).icon(IconId::new(l.icon))
            })
            .chain(std::iter::once(copy)),
    )
}

impl PdfCraftApp {
    /// Opens the About window on `tab` (Help ▸ About, `help.about`).
    pub(crate) fn open_about(&mut self, tab: AboutTab) {
        crate::dialogs::host::open(self, HostedAbout::new(info(self.build_version.as_deref()), crate::credits_data::credits()).layout(AboutLayout::Branded).tab(tab));
    }

    /// Opens the link the user activated in the About window, the way the `help.*` link commands do.
    pub(crate) fn about_pass(&mut self, _ctx: &egui::Context) {
        let Some(url) = self.dialogs.get_mut::<HostedAbout>().and_then(HostedAbout::take_link) else {
            return;
        };
        if url == COPY_LINK {
            self.copy_about_text();
        } else {
            self.open_url(&url);
        }
    }

    /// Puts the version, build, machine and renderer on the clipboard and says so.
    fn copy_about_text(&mut self) {
        let text = pdfcraft_engine::build_info::about_text_here(
            self.build_version.as_deref(),
            self.build_commit.as_deref(),
            self.build_date.as_deref(),
            self.renderer.as_deref(),
        );
        self.cancel_text_copies();
        if self.put_text(&text) {
            self.notify_tr("Copied the version info");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use craft::host::queue::{JobQueue, Priority, QueueOptions};
    use craft::host::{ManualJobs, Wake};
    use craft::platform::clipboard::{Clipboard, EventClipboard};

    use super::PdfCraftApp;

    #[test]
    fn about_community_links_keep_their_icons_and_destinations() {
        let info = super::info(None);
        assert_eq!(info.links.len(), pdfcraft_engine::links::LINKS.len() + 1);
        for (shown, expected) in info.links.iter().zip(pdfcraft_engine::links::LINKS) {
            assert_eq!(shown.url, expected.url);
            assert_eq!(shown.icon, Some(craft::behavior::IconId::new(expected.icon)));
        }
    }

    #[test]
    fn about_copy_keeps_the_report_when_an_older_document_copy_finishes() {
        for finished in [false, true] {
            let recorded = Arc::new(Mutex::new(Vec::new()));
            let writes = recorded.clone();
            let mut app = PdfCraftApp::for_unit_tests();
            app.clipboard = Clipboard::new(EventClipboard::new(
                || 0,
                move |flavors| {
                    writes.lock().unwrap().push(flavors[0].data.clone());
                    Ok(0)
                },
            ));
            app.create_blank();
            app.text_copies = JobQueue::new(Arc::new(ManualJobs::new()), Wake::none(), QueueOptions::default());
            let id = app.views[0].id;
            app.text_copies.submit(id, Priority::BACKGROUND, |_| crate::state::CopyStep::Done("Older document text".into()));
            if finished {
                assert!(app.text_copies.finish(std::time::Duration::from_secs(1)));
            }
            app.copy_about_text();
            assert!(app.text_copies.finish(std::time::Duration::from_secs(1)));
            app.drain_text_copies(&egui::Context::default());
            let writes = recorded.lock().unwrap();
            assert_eq!(writes.len(), 1);
            assert!(std::str::from_utf8(&writes[0]).unwrap().starts_with("PdfCraft "));
        }
    }
}
