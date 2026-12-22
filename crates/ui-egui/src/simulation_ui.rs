//! View ▸ Simulation profile: the menu's three choices for the active document (none, its output
//! intent, an ICC file). The engine holds the setting; see `pdfcraft_engine::Session`.

use craft::host::{PickRequest, Picked};
use pdfcraft_engine::{DocId, SimulationProfile};

use crate::PdfCraftApp;

/// Which of the menu's choices is in force.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SimulationSource {
    None,
    OutputIntent,
    File,
}

impl PdfCraftApp {
    fn simulation_doc(&self) -> Option<DocId> {
        self.active.and_then(|i| self.views.get(i)).map(|v| v.id)
    }

    /// The active document's choice; `None` without a document.
    pub(crate) fn simulation_source(&self) -> Option<SimulationSource> {
        let id = self.simulation_doc()?;
        Some(match self.session.simulation_profile(id) {
            None => SimulationSource::None,
            Some(p) if p.is_output_intent() => SimulationSource::OutputIntent,
            Some(_) => SimulationSource::File,
        })
    }

    /// Show the active document through `profile` and say so.
    pub(crate) fn set_simulation(&mut self, profile: Option<SimulationProfile>) {
        let Some(id) = self.simulation_doc() else { return };
        self.set_document_simulation(id, profile);
    }

    fn set_document_simulation(&mut self, id: DocId, profile: Option<SimulationProfile>) {
        let name = profile.as_ref().map(|p| p.name().to_string());
        if !self.session.set_simulation_profile(id, profile) {
            return;
        }
        for view in self.views.iter_mut().filter(|v| v.id == id) {
            view.invalidate_content();
        }
        match name {
            None => self.notify_tr("Simulation profile off"),
            Some(name) if name.is_empty() => self.notify_tr("Simulating the chosen profile (approximate)"),
            Some(name) => self.notify_fmt("Simulating {name} (approximate)", &[("name", &name)]),
        }
    }

    pub(crate) fn simulate_output_intent(&mut self) {
        let Some(doc) = self.simulation_doc().and_then(|id| self.session.get(id)) else { return };
        match doc.output_intent_profile() {
            Ok(profile) => self.set_simulation(Some(profile)),
            Err(e) => self.notify_fmt("Couldn't simulate the output intent: {e}", &[("e", &e)]),
        }
    }

    pub(crate) fn pick_simulation_profile(&mut self) {
        let Some(id) = self.simulation_doc() else { return };
        let request = PickRequest::open("simulation-profile").title(tl!("Choose a simulation profile")).filter(tl!("ICC profiles"), &["icc", "icm"]);
        let target = self.pick_target(Some(id));
        self.pick_file(request, target, move |app, _, picked| {
            let read = match picked {
                Picked::Paths(paths) => match paths.first() {
                    Some(path) => pdfcraft_engine::read_simulation_profile(path),
                    None => return,
                },
                // The web build hands over the file's bytes.
                Picked::Contents(files) => match files.first() {
                    Some((name, bytes)) => pdfcraft_engine::simulation_profile_from_bytes(bytes).map_err(|e| format!("{name}: {e}")),
                    None => return,
                },
                _ => return,
            };
            match read {
                Ok(profile) => app.set_document_simulation(id, Some(profile)),
                Err(e) => app.notify_fmt("Couldn't use the simulation profile: {e}", &[("e", &e)]),
            }
        });
    }
}
