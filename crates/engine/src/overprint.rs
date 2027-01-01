//! Overprint preview: whether a document opens with it, and switching it per document.
//!
//! The preview itself is the renderer's (`RenderConfig::overprint_preview`). A document opens with it by the
//! session's [`OverprintDefault`]; none does until the user chooses otherwise (`PdfX` picks the files made for print
//! exchange: a PDF/X output intent, ISO 32000-2 §14.11.5).

use pdfcraft_cos::Document as Cos;

use crate::{DocId, Session, render_threads};
use pdfcraft_render::RenderPool;

/// Output intents read when looking for a PDF/X one; a real file lists one or two.
const MAX_INTENTS: usize = 64;

/// Which documents open with overprint preview on; a session starts with `Never`, so the preview is opt-in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OverprintDefault {
    /// Files with a PDF/X output intent.
    PdfX,
    Always,
    #[default]
    Never,
}

impl OverprintDefault {
    /// Every choice, in the order a menu lists them.
    pub const ALL: [Self; 3] = [Self::PdfX, Self::Always, Self::Never];

    /// The stable name settings and automation use.
    pub fn id(self) -> &'static str {
        match self {
            Self::PdfX => "pdfx",
            Self::Always => "always",
            Self::Never => "never",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|d| d.id() == id)
    }

    /// Whether a document opens with the preview on; `pdfx` says whether it is a PDF/X file.
    pub fn applies(self, pdfx: bool) -> bool {
        match self {
            Self::PdfX => pdfx,
            Self::Always => true,
            Self::Never => false,
        }
    }
}

/// Whether the catalog lists an output intent of subtype `GTS_PDFX` (ISO 32000-2 §14.11.5).
pub fn declares_pdfx(cos: &Cos) -> bool {
    let Some(root) = cos.root() else { return false };
    let catalog = cos.get(root);
    let Some(intents) = catalog.as_dict().and_then(|c| c.get(b"OutputIntents")).map(|o| cos.resolve(o)) else { return false };
    let Some(intents) = intents.as_array() else { return false };
    intents.iter().take(MAX_INTENTS).any(|intent| {
        let intent = cos.resolve(intent);
        intent.as_dict().and_then(|d| d.get(b"S")).is_some_and(|s| cos.resolve(s).as_name() == Some(b"GTS_PDFX".as_slice()))
    })
}

/// [`declares_pdfx`] for the structure a document opened with, if it has one.
pub(crate) fn opens_with_preview(default: OverprintDefault, cos: Option<&Cos>) -> bool {
    default.applies(cos.is_some_and(declares_pdfx))
}

impl Session {
    /// Which documents open with overprint preview on from now on.
    pub fn set_overprint_default(&mut self, default: OverprintDefault) {
        self.overprint_default = default;
    }

    pub fn overprint_default(&self) -> OverprintDefault {
        self.overprint_default
    }

    /// Turn overprint preview on or off for one document's view. Returns
    /// whether anything changed; callers must drop cached rasters for the document.
    pub fn set_overprint_preview(&mut self, id: DocId, on: bool) -> bool {
        let Some(doc) = self.docs.iter_mut().find(|d| d.id == id) else { return false };
        if doc.overprint_preview == on {
            return false;
        }
        doc.overprint_preview = on;
        doc.renderer = RenderPool::new(doc.display.clone(), render_threads(), crate::live_scripts::screen_config(doc));
        doc.generation += 1;
        true
    }

    /// Whether the document is shown with overprint preview; `None` when no such document is open.
    pub fn overprint_preview(&self, id: DocId) -> Option<bool> {
        Some(self.get(id)?.overprint_preview)
    }

    /// Whether the document has a PDF/X output intent; `None` when no such document is open or
    /// its structure could not be read.
    pub fn is_pdfx(&self, id: DocId) -> Option<bool> {
        Some(declares_pdfx(&self.get(id)?.editor.as_ref()?.cos))
    }
}

#[cfg(test)]
mod tests {
    use super::OverprintDefault;
    use crate::Session;
    use std::sync::Arc;

    /// A one-page file; `intent` is its catalog's `/OutputIntents` entry, if any.
    fn file(intent: &str) -> Arc<Vec<u8>> {
        let pdf = format!(
            "%PDF-1.7\n1 0 obj << /Type /Catalog /Pages 2 0 R {intent} >> endobj\n\
             2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n\
             3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] >> endobj\n\
             trailer << /Root 1 0 R >>\n%%EOF"
        );
        Arc::new(pdf.into_bytes())
    }

    const PDFX: &str = "/OutputIntents [<< /Type /OutputIntent /S /GTS_PDFX /OutputConditionIdentifier (Synthetic) >>]";
    const PDFA: &str = "/OutputIntents [<< /Type /OutputIntent /S /GTS_PDFA1 /OutputConditionIdentifier (Synthetic) >>]";

    fn opened(default: OverprintDefault, intent: &str) -> bool {
        let mut session = Session::default();
        session.set_overprint_default(default);
        let id = session.open("t.pdf", None, file(intent), None).expect("opens");
        session.overprint_preview(id).expect("open")
    }

    #[test]
    fn a_fresh_session_opens_a_pdfx_file_with_the_preview_off() {
        assert_eq!(OverprintDefault::default(), OverprintDefault::Never);
        let mut session = Session::default();
        let id = session.open("t.pdf", None, file(PDFX), None).expect("opens");
        assert_eq!(session.overprint_preview(id), Some(false));
        assert_eq!(session.overprint_default(), OverprintDefault::Never);
    }

    #[test]
    fn choosing_pdfx_turns_the_preview_on_for_a_pdfx_file_and_not_others() {
        assert!(opened(OverprintDefault::PdfX, PDFX));
        assert!(!opened(OverprintDefault::PdfX, PDFA));
        assert!(!opened(OverprintDefault::PdfX, ""));
    }

    #[test]
    fn the_default_can_be_always_or_never() {
        assert!(opened(OverprintDefault::Always, ""));
        assert!(!opened(OverprintDefault::Never, PDFX));
    }

    #[test]
    fn switching_the_preview_reports_a_change_once() {
        let mut session = Session::default();
        let id = session.open("t.pdf", None, file(""), None).expect("opens");
        assert!(session.set_overprint_preview(id, true));
        assert!(!session.set_overprint_preview(id, true));
        assert_eq!(session.overprint_preview(id), Some(true));
        assert_eq!(session.is_pdfx(id), Some(false));
    }

    /// Exports draw the file, and page pictures (thumbnails) the plain view: the preview a PDF/X
    /// file opens with stays out of both.
    #[test]
    fn exports_and_page_pictures_are_drawn_without_the_preview() {
        let content = "1 0 0 0 k 0 0 100 100 re f /GS1 gs 0 1 0 0 k 25 25 50 50 re f";
        let pdf = format!(
            "%PDF-1.7\n1 0 obj << /Type /Catalog /Pages 2 0 R {PDFX} >> endobj\n\
             2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n\
             3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Resources << /ExtGState << /GS1 << /OP true /op true /OPM 1 >> >> >> /Contents 4 0 R >> endobj\n\
             4 0 obj << /Length {} >> stream\n{content}\nendstream endobj\n\
             trailer << /Root 1 0 R >>\n%%EOF",
            content.len()
        );
        let mut session = Session::default();
        session.set_overprint_default(OverprintDefault::PdfX);
        let id = session.open("x.pdf", None, Arc::new(pdf.into_bytes()), None).expect("opens");
        let export = |session: &Session| crate::export::Exporter::new(session.get(id).expect("open")).png(0, 72.0).expect("exports");
        let picture = |session: &Session| {
            let doc = session.get(id).expect("open");
            let config = session.render_config(id).expect("open");
            pdfcraft_render::PageRenderer::new(doc.display.clone(), config)
                .render(pdfcraft_render::RenderRequest { scale: 1.0, ..Default::default() })
                .rgba
        };
        assert_eq!(session.overprint_preview(id), Some(true));
        let (export_on, picture_on) = (export(&session), picture(&session));
        assert!(!picture_on.is_empty(), "the page is drawn");
        session.set_overprint_preview(id, false);
        assert_eq!(export_on, export(&session), "the export is the same either way");
        assert!(picture_on == picture(&session), "the page picture is the same either way");
    }
}
