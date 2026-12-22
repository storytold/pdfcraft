//! Simulation profile (soft proof): how a page would look through an ICC profile.
//!
//! The finished sRGB raster is taken into the profile and back to sRGB (relative colorimetric),
//! so what the profile can't reproduce shows as the nearest colour it can. It works on the
//! raster, not object by object: colours have already been converted to sRGB by then, so a CMYK
//! page's own ink values are not kept, and paper white and black ink are not simulated.
//! Display only; the document never changes.

use std::sync::Arc;

use craft_cms::{Builtin, ColorSpace, Intent, Profile, Transform};

/// The largest ICC profile taken. Press profiles with large tables are a few megabytes.
pub const MAX_SIMULATION_PROFILE_BYTES: usize = 32 << 20;

/// Pixels converted at a time, so the scratch copy stays small however large the raster is.
const CHUNK_PIXELS: usize = 1 << 18;

/// A profile the page can be simulated through, with its transform built.
#[derive(Clone)]
pub struct SimulationProfile {
    name: String,
    /// The ICC bytes it was built from: with `output_intent`, what makes two settings the same.
    bytes: Arc<Vec<u8>>,
    /// It is the document's own output intent, not a chosen file.
    output_intent: bool,
    transform: Arc<Transform>,
}

impl PartialEq for SimulationProfile {
    fn eq(&self, other: &Self) -> bool {
        self.bytes == other.bytes && self.output_intent == other.output_intent
    }
}

impl std::fmt::Debug for SimulationProfile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SimulationProfile").field("name", &self.name).finish_non_exhaustive()
    }
}

impl SimulationProfile {
    /// `bytes` as a simulation profile. Refused, saying why, when they are too large, are not an
    /// ICC profile, describe a space other than grey, RGB or CMYK, or can't be converted both
    /// into and out of.
    pub fn from_bytes(bytes: &[u8]) -> Result<SimulationProfile, String> {
        if bytes.len() > MAX_SIMULATION_PROFILE_BYTES {
            return Err(format!("larger than an ICC profile can be here ({} MB)", MAX_SIMULATION_PROFILE_BYTES >> 20));
        }
        let profile = Profile::parse(bytes).map_err(|e| format!("not a usable ICC profile: {e}"))?;
        if !matches!(profile.color_space, ColorSpace::Gray | ColorSpace::Rgb | ColorSpace::Cmyk) {
            return Err(format!("a {:?} profile can't be simulated: choose a grey, RGB or CMYK profile", profile.color_space));
        }
        let srgb = Builtin::Srgb.profile();
        let transform = Transform::proof(srgb, &profile, srgb, Intent::RelativeColorimetric, true, false)
            .map_err(|e| format!("can't simulate through this profile: {e}"))?;
        Ok(SimulationProfile {
            name: profile.description.trim().to_string(),
            bytes: profile.to_bytes(),
            output_intent: false,
            transform: Arc::new(transform),
        })
    }

    /// The profile's description (its `desc` tag), possibly empty.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Marks the profile as the document's own output intent.
    #[must_use]
    pub fn from_output_intent(self) -> Self {
        Self { output_intent: true, ..self }
    }

    /// Whether [`Self::from_output_intent`] marked it.
    pub fn is_output_intent(&self) -> bool {
        self.output_intent
    }

    /// Simulates straight-alpha sRGB pixels (RGBA) in place: a picture drawn over a page, such as
    /// a signature being dragged. Alpha is kept.
    pub fn apply_unpremultiplied(&self, rgba: &mut [u8]) -> Result<(), String> {
        let mut source = Vec::new();
        for chunk in rgba.chunks_mut(CHUNK_PIXELS * 4) {
            source.clear();
            source.extend_from_slice(chunk);
            self.transform.convert_u8(&source, 4, chunk, 4, true).map_err(|e| format!("can't simulate the profile: {e}"))?;
        }
        Ok(())
    }

    /// Simulates premultiplied sRGB pixels (RGBA) in place. Alpha is kept.
    pub(crate) fn apply(&self, rgba: &mut [u8]) -> Result<(), String> {
        let mut source = Vec::new();
        for chunk in rgba.chunks_mut(CHUNK_PIXELS * 4) {
            source.clear();
            source.extend_from_slice(chunk);
            // The profile converts colours, not colours scaled by their coverage.
            for px in source.as_chunks_mut::<4>().0 {
                let a = u32::from(px[3]);
                if a != 0 && a != 255 {
                    for c in &mut px[..3] {
                        *c = ((u32::from(*c) * 255 + a / 2) / a).min(255) as u8;
                    }
                }
            }
            self.transform.convert_u8(&source, 4, chunk, 4, true).map_err(|e| format!("can't simulate the profile: {e}"))?;
            for px in chunk.as_chunks_mut::<4>().0 {
                let a = u32::from(px[3]);
                if a != 255 {
                    for c in &mut px[..3] {
                        *c = ((u32::from(*c) * a + 127) / 255) as u8;
                    }
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PageRenderer, RenderConfig, RenderRequest};

    fn profile(of: Builtin) -> SimulationProfile {
        SimulationProfile::from_bytes(&of.profile().to_bytes()).unwrap()
    }

    #[test]
    fn a_grey_profile_takes_the_colour_out_and_keeps_white() {
        let mut px = [255, 0, 0, 255, 255, 255, 255, 255];
        profile(Builtin::SGray).apply(&mut px).unwrap();
        assert!(px[0].abs_diff(px[1]) <= 1 && px[1].abs_diff(px[2]) <= 1, "{px:?}");
        assert!(px[0] > 0 && px[0] < 255, "red reads as a mid grey: {px:?}");
        assert_eq!(&px[4..], &[255, 255, 255, 255]);
    }

    #[test]
    fn a_cmyk_profile_pulls_in_colours_no_press_can_print() {
        let mut px = [0, 255, 0, 255];
        profile(Builtin::CoatedCmyk).apply(&mut px).unwrap();
        assert!(px[1] < 250 && (px[0] > 5 || px[2] > 5), "screen green is duller in ink: {px:?}");
        assert!(px[1] > px[0] && px[1] > px[2], "and still green: {px:?}");
        assert_eq!(px[3], 255);
    }

    #[test]
    fn a_partly_covered_pixel_stays_premultiplied() {
        // Half-covered red, premultiplied: it must simulate as half-covered "simulated red".
        let mut full = [255, 0, 0, 255];
        let mut half = [128, 0, 0, 128, 0, 0, 0, 0];
        let grey = profile(Builtin::SGray);
        grey.apply(&mut full).unwrap();
        grey.apply(&mut half).unwrap();
        assert_eq!(half[3], 128);
        assert!(half[0].abs_diff(((u32::from(full[0]) * 128 + 127) / 255) as u8) <= 1, "{half:?} {full:?}");
        assert_eq!(&half[4..], &[0, 0, 0, 0]);
    }

    /// Only rasters that are looked at are simulated: a configuration that exports or prints
    /// carry, and a print preview, draw the page's own colours.
    #[test]
    fn only_looked_at_rasters_are_simulated() {
        let content = "1 0 0 rg 0 0 20 20 re f";
        let pdf = format!(
            "%PDF-1.7\n1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj\n2 0 obj<</Type/Pages/Kids[3 0 R]/Count 1/MediaBox[0 0 20 20]>>endobj\n\
             3 0 obj<</Type/Page/Parent 2 0 R/Contents 4 0 R>>endobj\n4 0 obj<</Length {}>>stream\n{content}\nendstream endobj\n\
             trailer<</Root 1 0 R>>\n%%EOF",
            content.len()
        );
        let bytes = Arc::new(pdf.into_bytes());
        let pixel = |config: RenderConfig, tag: u64| {
            let out = PageRenderer::new(bytes.clone(), config).render(RenderRequest { scale: 1.0, tag, ..Default::default() });
            assert_eq!(out.error, None);
            out.rgba[..4].to_vec()
        };
        let own = pixel(RenderConfig::default(), 0);
        let kept = RenderConfig { simulation: Some(profile(Builtin::SGray)), ..Default::default() };
        assert_eq!(pixel(RenderConfig::default().on_screen(), 0), own, "no profile: unchanged");
        assert_eq!(pixel(kept.clone(), 0), own, "exports and printing: unchanged");
        assert_eq!(pixel(kept.clone().on_screen(), crate::PRINT_TAG), own, "print preview: unchanged");
        assert_ne!(pixel(kept.on_screen(), 0), own, "on screen: simulated");
    }

    /// The proof is relative colorimetric, so a profile without the perceptual PCS-to-device
    /// table (`B2A0`) still works; one without any such table is refused.
    #[test]
    fn only_the_tables_the_proof_uses_are_required() {
        let without = |tags: &[&[u8]]| {
            let mut bytes = Builtin::CoatedCmyk.profile().to_bytes().to_vec();
            let count = u32::from_be_bytes(bytes[128..132].try_into().unwrap()) as usize;
            for entry in bytes[132..132 + count * 12].as_chunks_mut::<12>().0 {
                if tags.iter().any(|t| entry.starts_with(t)) {
                    entry[..4].copy_from_slice(b"zzzz");
                }
            }
            SimulationProfile::from_bytes(&bytes)
        };
        without(&[b"B2A0"]).unwrap();
        assert!(without(&[b"B2A0", b"B2A1", b"B2A2"]).unwrap_err().contains("can't simulate"));
    }

    #[test]
    fn what_is_not_a_usable_profile_is_refused_with_a_reason() {
        assert!(SimulationProfile::from_bytes(b"not a profile").unwrap_err().contains("ICC"));
        let lab = Builtin::LabD50.profile().to_bytes();
        assert!(SimulationProfile::from_bytes(&lab).unwrap_err().contains("grey, RGB or CMYK"));
        let whole = Builtin::CoatedCmyk.profile().to_bytes();
        assert!(SimulationProfile::from_bytes(&whole[..whole.len() / 2]).is_err());
        let huge = vec![0u8; MAX_SIMULATION_PROFILE_BYTES + 1];
        assert!(SimulationProfile::from_bytes(&huge).unwrap_err().contains("larger"));
    }
}
