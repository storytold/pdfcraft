//! Headless CPU rendering of PRC 3D models (ISO 14739-1) and U3D models (ECMA-363) to an RGBA image.
//!
//! Layer L3: depends on `craft-prc` and `craft-mesh` (the U3D reader). [`assemble`] turns a parsed
//! [`craft_prc::PrcFile`] into world-space meshes and [`assemble_u3d`] turns a U3D stream into the
//! same [`WorldMesh`]es through `craft_mesh::Scene`; [`render`] draws them from a [`Camera`] with one
//! depth-tested sample per pixel centre and a light at the camera; [`nav`] turns a viewer's input
//! into that camera. Single-threaded and GUI-free, so it runs unchanged on wasm32.
//! The image size is capped by [`MAX_RENDER_PIXELS`], the drawing work by [`MAX_RENDER_WORK`] and the
//! assembled model by [`MAX_ASSEMBLED_TRIANGLES`] and [`MAX_ASSEMBLED_VERTICES`]; bad input is an
//! error, never a panic.
#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

mod assemble;
pub mod nav;
mod raster;
mod render;
mod u3d;
mod vec3;

pub use assemble::{MAX_ASSEMBLED_TRIANGLES, MAX_ASSEMBLED_VERTICES, WorldMesh, assemble, place};
pub use render::{Bounds, Camera, Image, Lighting, MAX_RENDER_PIXELS, MAX_RENDER_WORK, Projection, RenderError, RenderOptions, render};
pub use u3d::{assemble_scene, assemble_u3d};
