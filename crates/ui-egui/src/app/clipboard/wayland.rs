//! The focused Wayland seat owns regular Copy and Paste. Access to the compositor's
//! separate data-control protocol (used for richer offers) is optional in a sandbox.
use craft::platform::clipboard::{Clipboard, ClipboardBackend, ClipboardError, ClipboardImage, EventClipboard, Flavor, RGBA8, SystemClipboard, TEXT};
use std::path::PathBuf;

struct WaylandClipboard {
    window: EventClipboard,
    direct: SystemClipboard,
    direct_write: bool,
    sandboxed: bool,
}

pub(super) fn clipboard(ctx: &egui::Context) -> Clipboard {
    backend(ctx, std::path::Path::new("/.flatpak-info").is_file())
}

fn backend(ctx: &egui::Context, sandboxed: bool) -> Clipboard {
    let pass = ctx.clone();
    let output = ctx.clone();
    let window = EventClipboard::new(
        move || pass.cumulative_pass_nr(),
        move |flavors| {
            if flavors.is_empty() {
                output.copy_text(String::new());
                return Ok(0);
            }
            for (index, flavor) in flavors.iter().enumerate() {
                if flavor.mime == TEXT
                    && let Ok(text) = std::str::from_utf8(&flavor.data)
                {
                    output.copy_text(text.to_owned());
                    return Ok(index);
                }
                if flavor.mime == RGBA8
                    && let Some(image) = flavor.rgba8_image().as_ref().and_then(super::color_image)
                {
                    output.copy_image(image);
                    return Ok(index);
                }
            }
            Err(ClipboardError::NoFormat)
        },
    );
    Clipboard::new(WaylandClipboard { window, direct: SystemClipboard::new(), direct_write: false, sandboxed })
}

/// Whether two clipboard texts read the same, ignoring line-end style and trailing blanks.
fn same_text(a: &[u8], b: &[u8]) -> bool {
    let norm = |t: &[u8]| String::from_utf8_lossy(t).replace("\r\n", "\n").trim_end().to_owned();
    norm(a) == norm(b)
}

impl WaylandClipboard {
    // An app-owned flavour never reaches the window. It is read from the data-control clipboard only while that
    // clipboard's own text is the text this paste delivered, so another application's newer copy is not mistaken for it.
    fn read_app_owned(&mut self, mimes: &[&str], limit: u64) -> Result<Option<Flavor>, ClipboardError> {
        let delivered = self.window.read(&[TEXT], limit)?;
        let held = self.direct.read(&[TEXT], limit).ok().flatten();
        match (delivered, held) {
            (Some(delivered), Some(held)) if same_text(&delivered.data, &held.data) => self.direct.read(mimes, limit),
            _ => Ok(None),
        }
    }

    // An event belongs to this user's paste. Reading a second connection could
    // substitute a different application's older clipboard item.
    fn reader(&mut self) -> &mut dyn ClipboardBackend {
        if self.window.formats().is_empty() { &mut self.direct } else { &mut self.window }
    }
}

impl ClipboardBackend for WaylandClipboard {
    fn write(&mut self, flavors: &[Flavor]) -> Result<usize, ClipboardError> {
        // Keep a rich offer where the compositor grants data-control. The ordinary
        // text/image alternative always travels through the focused window if denied.
        let rich = flavors.iter().any(|f| f.mime != TEXT && f.mime != RGBA8);
        if rich
            && !self.sandboxed
            && let Ok(index) = self.direct.write(flavors)
        {
            self.direct_write = true;
            return Ok(index);
        }
        let index = self.window.write(flavors)?;
        self.direct_write = false;
        Ok(index)
    }

    fn read(&mut self, mimes: &[&str], limit: u64) -> Result<Option<Flavor>, ClipboardError> {
        let app_owned = mimes.iter().any(|m| *m != TEXT && *m != RGBA8);
        if app_owned && !self.window.formats().is_empty() {
            return self.read_app_owned(mimes, limit);
        }
        self.reader().read(mimes, limit)
    }

    fn read_image(&mut self, limit: u64) -> Result<Option<ClipboardImage>, ClipboardError> {
        self.reader().read_image(limit)
    }

    fn read_files(&mut self, limit: usize) -> Result<Option<Vec<PathBuf>>, ClipboardError> {
        self.reader().read_files(limit)
    }

    fn has(&mut self, mimes: &[&str]) -> bool {
        self.reader().has(mimes)
    }

    fn offer(&mut self, flavors: Vec<Flavor>) {
        self.window.offer(flavors);
    }

    fn formats(&mut self) -> Vec<String> {
        self.reader().formats()
    }

    fn owns(&mut self) -> Option<bool> {
        if self.direct_write { self.direct.owns() } else { None }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts_match_across_line_end_styles_and_trailing_blanks() {
        assert!(same_text(b"a\r\nb\n", b"a\nb"));
        assert!(!same_text(b"a", b"b"));
    }

    #[test]
    fn flatpak_selection_uses_the_window_and_reads_the_paste_offer() {
        let ctx = egui::Context::default();
        let mut clipboard = backend(&ctx, true);
        let _ = clipboard.write(&[Flavor::new(super::super::HTML, b"<b>Sel</b>".to_vec()), Flavor::text("Sel")]).unwrap();
        assert!(ctx.output(|out| out.commands.iter().any(|c| matches!(c, egui::OutputCommand::CopyText(s) if s == "Sel"))));
        clipboard.offer_paste(vec![Flavor::text("from another app")]);
        assert_eq!(clipboard.read_text().unwrap().as_deref(), Some("from another app"));
        assert!(clipboard.read_image().unwrap().is_none());
        clipboard.set_synthetic(true);
        let _ = clipboard.write_text("injected").unwrap();
        assert!(ctx.output(|out| !out.commands.iter().any(|c| matches!(c, egui::OutputCommand::CopyText(s) if s == "injected"))));
    }

    #[test]
    fn window_image_offers_keep_the_pixels_and_respect_read_limits() {
        let ctx = egui::Context::default();
        let mut clipboard = backend(&ctx, true);
        let image = ClipboardImage { width: 2, height: 1, rgba: vec![255, 0, 0, 255, 0, 0, 255, 255] };
        let _ = clipboard.write_image(&image).unwrap();
        assert!(ctx.output(|out| out.commands.iter().any(|c| matches!(c, egui::OutputCommand::CopyImage(v) if v.size == [2, 1]))));
        let backend = clipboard.backend_mut();
        backend.offer(vec![Flavor::rgba8(&image)]);
        assert!(backend.has(&[RGBA8]));
        assert!(!backend.has(&[TEXT]));
        assert_eq!(backend.formats(), [RGBA8]);
        assert!(matches!(backend.read_image(4), Err(ClipboardError::TooLarge { limit: 4 })));
        assert_eq!(backend.read_image(8).unwrap(), Some(image));
        assert!(backend.read_files(1).unwrap().is_none());
        assert_eq!(backend.owns(), None);
    }

    #[test]
    fn unsupported_window_offers_preserve_the_clipboard_until_a_valid_copy_or_clear() {
        let ctx = egui::Context::default();
        let mut clipboard = backend(&ctx, true);
        let backend = clipboard.backend_mut();
        assert!(matches!(backend.write(&[Flavor::new(TEXT, vec![0xff]), Flavor::new(RGBA8, vec![0])]), Err(ClipboardError::NoFormat)));
        assert!(ctx.output(|out| out.commands.is_empty()));
        assert_eq!(backend.write(&[Flavor::new("application/x-unsupported", vec![1]), Flavor::text("fallback")]).unwrap(), 1);
        assert_eq!(backend.write(&[]).unwrap(), 0);
        assert!(ctx.output(|out| matches!(out.commands.last(), Some(egui::OutputCommand::CopyText(s)) if s.is_empty())));
    }
}
