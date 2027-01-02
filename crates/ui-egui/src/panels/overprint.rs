//! Use print production: the overprint preview switch for the open document. The registry command
//! `view.overprint_preview` (View ▸ Page display, the palette) does the same; automation has
//! `view_overprint_preview`.

use craft::ui::choice::Checkbox;
use craft::ui::contract::{Bind, Props as _, Show as _};
use craft::ui::display::{Shade, Text};

use super::PdfCraftApp;

/// The command the switch, the palette and automation share.
pub(crate) const COMMAND: &str = "view.overprint_preview";

impl PdfCraftApp {
    /// Whether the active document is shown with overprint preview; `None` without one.
    pub(crate) fn overprint_preview_on(&self) -> Option<bool> {
        let (_, id) = self.active_ids()?;
        self.session.overprint_preview(id)
    }

    /// Turns the active document's overprint preview on or off.
    pub(crate) fn toggle_overprint_preview(&mut self) {
        let Some((i, id)) = self.active_ids() else { return };
        let Some(on) = self.session.overprint_preview(id) else { return };
        if self.session.set_overprint_preview(id, !on) {
            // The rasters drawn so far have the old look.
            self.views[i].invalidate_content();
            // A dismissed note was about the old look: a fallback of the new one must be named.
            self.views[i].forget_warn_dismissals();
        }
    }
}

/// The switch with its note, in the print production tool group.
pub(super) fn switch(app: &mut PdfCraftApp, ui: &mut egui::Ui) {
    let state = app.overprint_preview_on();
    let pdfx = app.active_ids().and_then(|(_, id)| app.session.is_pdfx(id)).unwrap_or(false);
    let out = Checkbox::new(Bind::given(state.unwrap_or(false))).label(tl!("Overprint preview").to_owned()).enabled(state.is_some()).show(ui);
    if out.events.landed().is_some() {
        app.run_command(&ui.ctx().clone(), COMMAND);
    }
    let note = if state.is_none() {
        tl!("Open a PDF to preview how its inks print.")
    } else if pdfx {
        tl!(
            "Shows inks set to overprint mixed as they would print on a press. This is a PDF/X file. Printing from here, thumbnails and the file itself don't change. A page is drawn at about 4 megapixels, so a deep zoom looks softer."
        )
    } else {
        tl!(
            "Shows inks set to overprint mixed as they would print on a press. Printing from here, thumbnails and the file itself don't change. A page is drawn at about 4 megapixels, so a deep zoom looks softer."
        )
    };
    Text::new(note.to_string()).shade(Shade::Muted).show(ui);
}
