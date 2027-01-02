//! View ▸ Simulation profile: show a document's pages through an ICC profile (soft proof), from a
//! file or the document's own output intent. A view setting: the file doesn't change, and
//! exports and printing are unaffected.

use std::path::Path;

use pdfcraft_cos::Object;
use pdfcraft_render::{MAX_SIMULATION_PROFILE_BYTES, RenderConfig, RenderPool, SimulationProfile};

use crate::{DocId, Document, Session, display_config, guard, render_threads};

/// Output intents looked at, at most.
const MAX_OUTPUT_INTENTS: usize = 64;

/// The simulation profile in the ICC file at `path`. The error names the file.
pub fn read_simulation_profile(path: &Path) -> Result<SimulationProfile, String> {
    let bytes = pdfcraft_print::colour::read_profile_file(path)?;
    simulation_profile_from_bytes(&bytes).map_err(|e| format!("{}: {e}", path.display()))
}

/// The simulation profile in `bytes`, for a file already read (the web build).
pub fn simulation_profile_from_bytes(bytes: &[u8]) -> Result<SimulationProfile, String> {
    guard(|| SimulationProfile::from_bytes(bytes))?
}

impl Document {
    /// The configuration of a preview drawn with the page view (a drag, an edit in progress).
    pub(crate) fn preview_config(&self) -> RenderConfig {
        RenderConfig { simulate: true, ..self.config.clone() }
    }

    /// The profile of the document's first output intent that embeds a usable one (ISO 32000-2
    /// §14.11.5), or why there is none.
    pub fn output_intent_profile(&self) -> Result<SimulationProfile, String> {
        let editor = self.editor.as_ref().ok_or("the document can't be read")?;
        let cos = &editor.cos;
        guard(|| {
            let catalog = cos.root().and_then(|r| cos.get(r).as_dict().cloned()).unwrap_or_default();
            let intents = catalog.get(b"OutputIntents").and_then(|o| cos.resolve(o).as_array().cloned()).unwrap_or_default();
            let mut refused = None;
            // For all the intents together, so a crafted file can't make each cost the maximum.
            let mut budget = MAX_SIMULATION_PROFILE_BYTES;
            for intent in intents.iter().take(MAX_OUTPUT_INTENTS) {
                let intent = cos.resolve(intent);
                let Some(profile) = intent.as_dict().and_then(|d| d.get(b"DestOutputProfile")) else { continue };
                let Object::Stream(stream) = &*cos.resolve(profile) else { continue };
                let bytes = match stream.decoded_within(budget) {
                    Ok(bytes) => bytes,
                    // A failed decode doesn't say what it cost, so it is the last one.
                    Err(e) => {
                        refused = Some(format!("the output intent's profile can't be read: {e}"));
                        break;
                    }
                };
                budget = budget.saturating_sub(bytes.len());
                match SimulationProfile::from_bytes(&bytes) {
                    Ok(p) => return Ok(p.from_output_intent()),
                    Err(e) => refused = Some(e),
                }
            }
            Err(refused.unwrap_or_else(|| "the document has no output intent with a colour profile".into()))
        })?
    }
}

impl Session {
    /// Show document `id`'s pages through `profile`, or as they are (`None`). Returns whether
    /// anything changed; callers must drop cached rasters for the document.
    pub fn set_simulation_profile(&mut self, id: DocId, profile: Option<SimulationProfile>) -> bool {
        let Some(doc) = self.docs.iter_mut().find(|d| d.id == id) else { return false };
        if doc.config.simulation == profile {
            return false;
        }
        doc.config.simulation = profile;
        doc.renderer = RenderPool::new(doc.display.clone(), render_threads(), display_config(&doc.config));
        doc.generation += 1;
        true
    }

    /// The profile document `id` is shown through, if any.
    pub fn simulation_profile(&self, id: DocId) -> Option<&SimulationProfile> {
        self.get(id)?.config.simulation.as_ref()
    }
}
