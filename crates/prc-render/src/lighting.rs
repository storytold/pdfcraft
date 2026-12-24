// Portions adapted from pdfcer (https://github.com/KenM76/pdfcer).
// Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.
//! The named lighting schemes a 3D view may select, as sets of infinite lights plus an ambient term.
//!
//! Source: ISO 32000-1 §13.6.4.5, Tables 309 and 310 (ISO 32000-2 §13.6.4.5, Tables 320 and 321), with
//! the camera axes of §13.6.5.
//!
//! # Choices the standard leaves open
//!
//! - **Frame.** A table direction `(x, y, z)` is read in the camera frame of §13.6.5: `x` along the
//!   camera's right, `y` along its up and `z` along its forward axis, so the lights turn with the camera.
//! - **Camera light.** A light whose table direction is `(0, 0, 0)` is the light attached to the camera:
//!   it shines from the eye, along the ray to the eye at the shaded point.
//! - **Normalised directions.** Table directions are scaled to unit length; only their direction counts.
//! - **Both sides lit.** A light reaches a face by `|n · d|`, so either side of a surface is lit alike.
//! - **Shading model.** The shade is `Σ colour · |n · d|` per channel, which scales the surface colour;
//!   the ambient term is then added to that, as the standard says it is added to the material's
//!   diffuse colour (so a black surface under an ambient term shows the term). A channel past full
//!   saturates.
//! - **Artwork** means the artwork's own lights; this renderer has none from the model, so it selects
//!   [`Lighting::Headlight`]. **None** selects [`Lighting::Unlit`]: each surface in its own colour.

use crate::Lighting;
use crate::vec3::{Vec3, add, dot, normalize, scale};

/// A lighting scheme of ISO 32000-1 Table 310 other than `Artwork` and `None`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum LightingScheme {
    /// Three blue-grey lights.
    White,
    /// Three light-grey lights.
    Day,
    /// A yellow, an aqua and a blue light.
    Night,
    /// Three grey lights and a moderate ambient term.
    Hard,
    /// A red, a green and a blue light.
    Primary,
    /// Three blue lights.
    Blue,
    /// Three red lights.
    Red,
    /// Six grey lights along the major axes.
    Cube,
    /// Three grey lights and one at the camera.
    Cad,
    /// One light at the camera and a low ambient term.
    Headlamp,
}

/// One infinite light of a scheme: its DeviceRGB colour and its table direction.
struct Lamp {
    rgb: Vec3,
    toward: Vec3,
}

/// One scheme's row group of Table 310.
struct Rig {
    ambient: Vec3,
    lamps: &'static [Lamp],
}

const fn lamp(rgb: Vec3, toward: Vec3) -> Lamp {
    Lamp { rgb, toward }
}

const DARK: Vec3 = [0.0; 3];

/// Table directions that several schemes repeat for their first, second and third lights.
const KEY_DIR: Vec3 = [-2.0, -1.5, -0.5];
const FILL_DIR: Vec3 = [2.0, 1.1, -2.5];
const BACK_DIR: Vec3 = [0.0, 0.0, 2.0];
const AT_EYE: Vec3 = [0.0; 3];
const GREY4: Vec3 = [0.4; 3];

const WHITE: Rig =
    Rig { ambient: DARK, lamps: &[lamp([0.38, 0.38, 0.45], KEY_DIR), lamp([0.6, 0.6, 0.67], FILL_DIR), lamp([0.5, 0.5, 0.57], [-0.5, 0.0, 2.0])] };
const DAY: Rig =
    Rig { ambient: DARK, lamps: &[lamp([0.5, 0.5, 0.5], KEY_DIR), lamp([0.8, 0.8, 0.9], FILL_DIR), lamp([0.9, 0.9, 0.9], [0.02, 0.01, 2.0])] };
const NIGHT: Rig =
    Rig { ambient: DARK, lamps: &[lamp([1.0, 0.75, 0.39], KEY_DIR), lamp([0.31, 0.47, 0.55], FILL_DIR), lamp([0.5, 0.5, 1.0], BACK_DIR)] };
const HARD: Rig = Rig {
    ambient: [0.5; 3],
    lamps: &[lamp([0.5, 0.5, 0.5], [-1.5, -1.5, -1.5]), lamp([0.8, 0.8, 0.9], [1.5, 1.5, -1.5]), lamp([0.9, 0.9, 0.9], [-0.5, 0.0, 2.0])],
};
const PRIMARY: Rig =
    Rig { ambient: DARK, lamps: &[lamp([1.0, 0.2, 0.5], KEY_DIR), lamp([0.2, 1.0, 0.5], FILL_DIR), lamp([0.0, 0.0, 1.0], BACK_DIR)] };
const BLUE: Rig =
    Rig { ambient: DARK, lamps: &[lamp([0.4, 0.4, 0.7], KEY_DIR), lamp([0.75, 0.75, 0.95], FILL_DIR), lamp([0.7, 0.7, 0.95], BACK_DIR)] };
const RED: Rig = Rig { ambient: DARK, lamps: &[lamp([0.8, 0.3, 0.4], KEY_DIR), lamp([0.95, 0.5, 0.7], FILL_DIR), lamp([0.95, 0.4, 0.5], BACK_DIR)] };
const CUBE: Rig = Rig {
    ambient: DARK,
    lamps: &[
        lamp(GREY4, [1.0, 0.01, 0.01]),
        lamp(GREY4, [0.01, 1.0, 0.01]),
        lamp(GREY4, [0.01, 0.01, 1.0]),
        lamp(GREY4, [-1.0, 0.01, 0.01]),
        lamp(GREY4, [0.01, -1.0, 0.01]),
        lamp(GREY4, [0.01, 0.01, -1.0]),
    ],
};
const CAD: Rig = Rig {
    ambient: DARK,
    lamps: &[
        lamp([0.72, 0.72, 0.81], AT_EYE),
        lamp([0.2, 0.2, 0.2], KEY_DIR),
        lamp([0.32, 0.32, 0.32], FILL_DIR),
        lamp([0.36, 0.36, 0.36], [0.04, 0.01, 2.0]),
    ],
};
const HEADLAMP: Rig = Rig { ambient: [0.1; 3], lamps: &[lamp([0.8, 0.8, 0.9], AT_EYE)] };

impl LightingScheme {
    /// Every scheme, in Table 310 order.
    pub const ALL: [LightingScheme; 10] = [
        LightingScheme::White,
        LightingScheme::Day,
        LightingScheme::Night,
        LightingScheme::Hard,
        LightingScheme::Primary,
        LightingScheme::Blue,
        LightingScheme::Red,
        LightingScheme::Cube,
        LightingScheme::Cad,
        LightingScheme::Headlamp,
    ];

    /// The scheme's `Subtype` name, as written in a 3D lighting scheme dictionary.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            LightingScheme::White => "White",
            LightingScheme::Day => "Day",
            LightingScheme::Night => "Night",
            LightingScheme::Hard => "Hard",
            LightingScheme::Primary => "Primary",
            LightingScheme::Blue => "Blue",
            LightingScheme::Red => "Red",
            LightingScheme::Cube => "Cube",
            LightingScheme::Cad => "CAD",
            LightingScheme::Headlamp => "Headlamp",
        }
    }

    /// The lighting a dictionary's `Subtype` name selects: `Artwork` and `None` as the module docs
    /// say, a Table 310 scheme as itself, and `None` for a name the table does not list (the
    /// dictionary is then ignored). Names match exactly, case included.
    #[must_use]
    pub fn lighting_for(name: &str) -> Option<Lighting> {
        match name {
            "Artwork" => Some(Lighting::Headlight),
            "None" => Some(Lighting::Unlit),
            other => {
                for scheme in LightingScheme::ALL {
                    if scheme.name() == other {
                        return Some(Lighting::Scheme(scheme));
                    }
                }
                None
            }
        }
    }

    fn rig(self) -> &'static Rig {
        match self {
            LightingScheme::White => &WHITE,
            LightingScheme::Day => &DAY,
            LightingScheme::Night => &NIGHT,
            LightingScheme::Hard => &HARD,
            LightingScheme::Primary => &PRIMARY,
            LightingScheme::Blue => &BLUE,
            LightingScheme::Red => &RED,
            LightingScheme::Cube => &CUBE,
            LightingScheme::Cad => &CAD,
            LightingScheme::Headlamp => &HEADLAMP,
        }
    }
}

/// Where a placed light shines from.
enum Beam {
    /// A fixed world direction, unit length.
    Fixed(Vec3),
    /// From the eye.
    Eye,
}

/// A scheme's lights placed in world space for one camera.
pub(crate) struct SchemeShader {
    ambient: Vec3,
    beams: Vec<(Vec3, Beam)>,
    /// Unit vector from the scene back toward the camera, for the camera light when no ray is given.
    back: Vec3,
}

impl SchemeShader {
    /// `scheme`'s lights for a camera whose world-space right, up and forward axes are `basis`.
    pub(crate) fn new(scheme: LightingScheme, basis: &[Vec3; 3]) -> SchemeShader {
        let [right, up, forward] = *basis;
        let to_world = |[x, y, z]: Vec3| add(add(scale(right, x), scale(up, y)), scale(forward, z));
        let rig = scheme.rig();
        let beams = rig.lamps.iter().map(|l| (l.rgb, normalize(to_world(l.toward)).map_or(Beam::Eye, Beam::Fixed))).collect();
        SchemeShader { ambient: rig.ambient, beams, back: scale(forward, -1.0) }
    }

    /// The ambient term, per channel, added to the lit surface colour.
    pub(crate) fn ambient(&self) -> Vec3 {
        self.ambient
    }

    /// The per-channel light reaching a surface with unit normal `n`; `towards` is the unit
    /// direction from the surface to the eye, when there is one.
    pub(crate) fn shade(&self, n: Vec3, towards: Option<Vec3>) -> Vec3 {
        let eye = towards.unwrap_or(self.back);
        self.beams.iter().fold([0.0; 3], |sum, (rgb, beam)| {
            let d = match beam {
                Beam::Fixed(d) => *d,
                Beam::Eye => eye,
            };
            add(sum, scale(*rgb, dot(n, d).abs().min(1.0)))
        })
    }
}

#[cfg(test)]
mod tests;
