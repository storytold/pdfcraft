//! Output Preview: a page's separations (one plate per ink), ink coverage, and a composite
//! that shows what the inks print, overprinting included.
//!
//! The plates, their coverage figures and the composite come from `craft-prepress`
//! ([`craft_prepress::plates`], [`craft_prepress::Plates`]); this module gives them the shape the
//! panel and the automation tool use. Process colour that isn't CMYK converts through the page's
//! output intent (ISO 32000-2 §14.11.5) when it has a CMYK profile, else by the ISO 32000-2
//! §10.4.2.4 device formulas; [`Separations::simulation`] says which.
//!
//! Plates are made from the document's bytes alone, so the view settings of a tab (layer
//! choices, hidden comments, reading colours) and a password do not reach them.

use std::sync::Arc;

use craft_pdf::interpret::color::CmykConversion;
use craft_prepress::{CmsConversion, Conversion, Fallback, InkId, Options, Plates};

use crate::{PageRenderer, Pixels};

pub use craft_prepress::{Above, Coverage, InkStats, MAX_PLATE_PIXELS, MAX_SPOT_INKS, Stats};

/// How process colour from other spaces became CMYK on the process plates.
#[derive(Clone, Debug, PartialEq)]
pub enum Simulation {
    /// Through the CMYK profile of an output intent.
    OutputIntent {
        /// The profile's description, else the intent's output condition.
        profile: String,
        /// The intent's `/OutputConditionIdentifier` (a registered name such as `FOGRA39`).
        condition: Option<String>,
    },
    /// Through a profile the caller loaded: the page has no output intent with a usable CMYK
    /// profile.
    Profile {
        /// The profile's description.
        profile: String,
    },
    /// By the device formulas: the page has no output intent with a usable CMYK profile.
    DeviceFormulas,
}

impl Simulation {
    /// What is simulated, as the panel shows it: the profile, or "device formulas".
    pub fn label(&self) -> &str {
        match self {
            Self::OutputIntent { profile, .. } | Self::Profile { profile } => profile,
            Self::DeviceFormulas => "device formulas",
        }
    }
}

/// An ink as Output Preview lists it.
#[derive(Clone, Debug, PartialEq)]
pub struct InkInfo {
    name: String,
    spot: bool,
    /// The ink at 100% in sRGB, for a swatch.
    pub swatch: [u8; 3],
}

impl InkInfo {
    /// The ink's name: `Cyan` … `Black`, or the spot colour's own name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// A spot colour rather than a process ink.
    pub fn is_spot(&self) -> bool {
        self.spot
    }
}

/// Converts no colour itself, so a composite uses the bundled CMYK conversion pages are drawn
/// with: a process ink alone keeps its usual colour.
struct Bundled;

impl CmykConversion for Bundled {
    fn from_srgb(&self, _: &[f32], _: &mut [f32]) -> Option<()> {
        None
    }

    fn from_pcs_xyz(&self, _: &[f32], _: &mut [f32]) -> Option<()> {
        None
    }
}

/// The largest profile [`check_simulation_profile`] takes, as large as an output intent's.
pub const MAX_PROFILE_BYTES: usize = 16 << 20;

/// Whether `icc` can be a simulation profile: a CMYK ICC profile that separates colour and
/// shows its inks on screen.
pub fn check_simulation_profile(icc: &[u8]) -> Result<(), String> {
    check_simulation_profile_size(icc.len() as u64)?;
    simulation_press(icc).map(drop)
}

/// The size half of [`check_simulation_profile`], for a file's length before it is read.
pub fn check_simulation_profile_size(len: u64) -> Result<(), String> {
    if len > MAX_PROFILE_BYTES as u64 {
        return Err("the profile is larger than 16 MB".into());
    }
    Ok(())
}

fn simulation_press(icc: &[u8]) -> Result<CmsConversion, String> {
    let press = CmsConversion::new(icc).map_err(|e| e.to_string())?;
    press.to_srgb8(&[0; 4], &mut [0; 3]).ok_or("the profile cannot convert ink values to screen colour")?;
    Ok(press)
}

/// A page separated into plates, one per ink.
pub struct Separations {
    pub page: usize,
    pub width: u32,
    pub height: u32,
    /// Device pixels per point the plates were rendered at.
    pub scale: f32,
    /// Whether the plates honour overprinting (`OP`, `op`, `OPM`), as a separating device does.
    /// Without it every paint knocks out what is under it.
    pub overprint: bool,
    /// The process inks, then the spot inks the page paints, in the order first painted.
    pub inks: Vec<InkInfo>,
    /// Spot inks the page paints past [`MAX_SPOT_INKS`]: listed, not separated.
    pub unseparated: Vec<String>,
    /// How process colour from other spaces became CMYK.
    pub simulation: Simulation,
    plates: Plates,
    /// The printing condition the plates are shown through: the loaded profile, else the output
    /// intent's when [`simulation`](Self::simulation) used it.
    press: Option<Arc<CmsConversion>>,
}

impl std::fmt::Debug for Separations {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Separations")
            .field("page", &self.page)
            .field("size", &(self.width, self.height))
            .field("inks", &self.inks)
            .field("simulation", &self.simulation)
            .finish_non_exhaustive()
    }
}

impl Separations {
    /// Separates page `page` (from 0) of the PDF `bytes` at `dpi` (reduced to fit
    /// [`MAX_PLATE_PIXELS`]).
    pub fn new(bytes: &[u8], page: usize, dpi: f32, overprint: bool) -> Result<Self, String> {
        Self::with_profile(bytes, page, dpi, overprint, None)
    }

    /// [`Self::new`], shown through the CMYK ICC profile `profile` when there is one. The
    /// composite and swatches use it in place of the output intent's; process colour that isn't
    /// CMYK separates through it only when the page has no usable output intent.
    pub fn with_profile(bytes: &[u8], page: usize, dpi: f32, overprint: bool, profile: Option<Arc<[u8]>>) -> Result<Self, String> {
        let loaded = profile.as_deref().map(simulation_press).transpose()?;
        let opts = Options { overprint, fallback: profile.map_or(Fallback::DeviceFormulas, Fallback::Profile) };
        let plates = craft_prepress::plates(bytes, page, dpi, &opts).map_err(|e| e.to_string())?;
        let (simulation, press) = match &plates.conversion {
            Conversion::OutputIntent { profile, condition } => {
                let press = craft_prepress::press_profile(bytes, page, &opts).ok().flatten().and_then(|p| CmsConversion::from_profile(p).ok());
                // The plates are in this profile's inks; the swatches and composite need it to
                // show them, so a profile that cannot is refused, not shown another way. A loaded
                // profile shows them instead, so then the intent's needn't.
                if loaded.is_none()
                    && let Some(press) = &press
                {
                    press.to_srgb8(&[0; 4], &mut [0; 3]).ok_or("the output intent's CMYK profile cannot convert ink values to screen colour")?;
                }
                let press = press.map(Arc::new);
                (Simulation::OutputIntent { profile: profile.clone(), condition: condition.clone() }, press)
            }
            Conversion::Fallback { profile } => (Simulation::Profile { profile: profile.clone() }, None),
            _ => (Simulation::DeviceFormulas, None),
        };
        let press = loaded.map(Arc::new).or(press);
        let mut separations = Self {
            page,
            width: plates.width,
            height: plates.height,
            scale: plates.dpi / 72.0,
            overprint,
            inks: Vec::new(),
            unseparated: plates.unseparated.clone(),
            simulation,
            plates,
            press,
        };
        separations.inks = separations
            .plates
            .inks
            .iter()
            .map(|(id, ink)| InkInfo { name: ink.name().to_string(), spot: ink.is_spot(), swatch: separations.swatch(id) })
            .collect();
        Ok(separations)
    }

    /// Whether the page may paint spot inks that are in neither [`Self::inks`] nor
    /// [`Self::unseparated`]: `craft-prepress` stops naming spot inks at four times
    /// [`MAX_SPOT_INKS`], so a list that long may have been cut. Approximate: spots seen only by later stages
    /// of the backend can leave the list short of that while still cut.
    pub fn spot_list_truncated(&self) -> bool {
        self.inks.iter().filter(|i| i.spot).count() + self.unseparated.len() >= MAX_SPOT_INKS * 4
    }

    fn conversion(&self) -> &dyn CmykConversion {
        match &self.press {
            Some(press) => press.as_ref(),
            None => &Bundled,
        }
    }

    /// Ink `id` alone and solid on one pixel of paper, as it shows.
    fn swatch(&self, id: InkId) -> [u8; 3] {
        let planes = (0..self.plates.planes.len()).map(|k| vec![if k == id.index() { 255 } else { 0 }]).collect();
        let one = Plates {
            inks: self.plates.inks.clone(),
            unseparated: Vec::new(),
            width: 1,
            height: 1,
            dpi: self.plates.dpi,
            conversion: self.plates.conversion.clone(),
            planes,
        };
        match one.composite(&[], self.conversion()).as_chunks::<3>().0 {
            [px, ..] => *px,
            [] => [255, 255, 255],
        }
    }

    /// Ink `index`'s plate: its tint per pixel (0 none, 255 solid), row-major.
    pub fn plate(&self, index: usize) -> Option<&[u8]> {
        self.plates.planes.get(index).map(Vec::as_slice)
    }

    /// The pixel under a point given in `0.0..1.0` fractions of the page's width and height.
    pub fn pixel_at(&self, u: f32, v: f32) -> Option<(u32, u32)> {
        self.plates.pixel_at(u, v)
    }

    /// Each ink's tint and the total of the enabled inks at pixel (`x`, `y`), in percent.
    pub fn coverage_at(&self, x: u32, y: u32, enabled: &[bool]) -> Option<Coverage> {
        self.plates.coverage_at(x, y, enabled)
    }

    /// Each ink's figures over the page and the highest total area coverage of the enabled inks.
    pub fn stats(&self, enabled: &[bool]) -> Stats {
        self.plates.stats(enabled)
    }

    /// The pixels whose total coverage of the enabled inks is above `limit` percent.
    pub fn above(&self, limit: f32, enabled: &[bool]) -> Above {
        self.plates.above(limit, enabled)
    }

    /// What the enabled inks print, as opaque premultiplied RGBA8: the process plates through
    /// the output intent's printing condition, or without one the CMYK conversion pages are
    /// drawn with, each spot ink multiplied over them by its own appearance. Pixels whose total
    /// coverage is above `warn`'s limit are painted in `warn`'s colour instead.
    pub fn composite(&self, enabled: &[bool], warn: Option<(f32, [u8; 3])>) -> Pixels {
        let mut rgb = self.plates.composite(enabled, self.conversion());
        if let Some((limit, colour)) = warn {
            self.plates.above(limit, enabled).paint(&mut rgb, colour);
        }
        Pixels::from(rgb.as_chunks::<3>().0.iter().map(|[r, g, b]| u32::from_ne_bytes([*r, *g, *b, 255])).collect::<Vec<_>>())
    }

    /// Ink `index`'s plate as film for display: opaque gray, black where the ink is solid.
    pub fn film(&self, index: usize) -> Option<Pixels> {
        let plate = self.plate(index)?;
        Some(Pixels::from(plate.iter().map(|t| u32::from_ne_bytes([255 - t, 255 - t, 255 - t, 255])).collect::<Vec<_>>()))
    }
}

impl PageRenderer {
    /// Separates page `page` (from 0) at `scale` device pixels per point. See [`Separations::new`].
    pub fn separate(&mut self, page: usize, scale: f32, overprint: bool) -> Result<Separations, String> {
        self.separate_with_profile(page, scale, overprint, None)
    }

    /// [`Self::separate`], shown through `profile`. See [`Separations::with_profile`].
    pub fn separate_with_profile(&mut self, page: usize, scale: f32, overprint: bool, profile: Option<Arc<[u8]>>) -> Result<Separations, String> {
        Separations::with_profile(self.bytes(), page, scale * 72.0, overprint, profile)
    }
}
