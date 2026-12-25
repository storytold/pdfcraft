//! Help ▸ Graphics diagnostics. The window supplies its startup facts once. The dialog,
//! clipboard and control channel all use the same report without reading the open document.

use craft::ui::contract::Bind;
use craft::ui::dialog::dialog_id;
use craft::ui::patterns::form_dialogs::{DialogFields, HostedParamDialog, Param, ParamDialog};

use crate::PdfCraftApp;

const KEY: &str = "help.graphics";

/// Renderer facts available to the desktop host. OpenGL does not expose a wgpu adapter.
pub struct GraphicsDetails {
    pub renderer: &'static str,
    pub selection: &'static str,
    pub software: Option<bool>,
    pub adapter: Option<String>,
    pub adapters: Vec<String>,
    pub overrides: Vec<&'static str>,
}

impl PdfCraftApp {
    pub(crate) fn graphics_report(&self) -> String {
        let mut lines = Vec::new();
        let unknown = tl!("Unknown");
        let details = self.graphics_details.as_ref();
        let renderer = details.map(|d| d.renderer).or(self.renderer.as_deref()).unwrap_or(unknown);
        lines.push(format!("{}: {renderer}", tl!("Renderer")));
        if let Some(d) = details {
            lines.push(format!("{}: {}", tl!("Selection"), tl!(d.selection)));
            if !d.overrides.is_empty() {
                lines.push(format!("{}: {}", tl!("Environment overrides"), d.overrides.join(", ")));
            }
            lines.push(format!("{}: {}", tl!("Adapter"), d.adapter.as_deref().unwrap_or(unknown)));
            if !d.adapters.is_empty() {
                lines.push(tl!("Available adapters").to_string());
                lines.extend(d.adapters.iter().cloned());
            }
        }
        let display = match details.and_then(|d| d.software) {
            Some(true) => tl!("Software"),
            Some(false) => tl!("GPU"),
            None => unknown,
        };
        lines.push(format!("{}: {display}", tl!("Compositing and display")));
        lines.push(format!("{}: CPU", tl!("Page rasterisation")));
        lines.push(format!("{}: CPU", tl!("3D rendering")));
        lines.join("\n")
    }

    pub(crate) fn open_graphics(&mut self, ctx: &egui::Context) {
        let report = self.graphics_report();
        let dialog = HostedParamDialog::new(ctx, KEY, DialogFields::new(), move |fields| {
            let rows = vec![Param::content_line("report", report.clone()).full_width()];
            ParamDialog::new(KEY, tl!("Graphics diagnostics"), rows).values(Bind::bound(fields)).ok_label(tl!("Copy report").into())
        });
        crate::dialogs::host::open(self, dialog);
    }

    pub(crate) fn graphics_pass(&mut self) {
        if self.dialogs.take_by_id::<HostedParamDialog>(dialog_id(KEY)).and_then(|r| r.ok()).is_none() {
            return;
        }
        self.cancel_text_copies();
        if self.put_text(&self.graphics_report()) {
            self.notify_tr("Copied the graphics report");
        }
    }
}
