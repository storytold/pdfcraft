//! U3D models (ECMA-363) read by `craft-mesh` and placed in the world, ready for [`crate::render`].
//!
//! A 3D annotation's `/Subtype /U3D` stream is decoded into a `craft_mesh::Scene` (through
//! `craft_mesh::u3d::read`); each placed mesh part becomes a [`WorldMesh`], coloured by its
//! material's base colour. Material colours are converted back from the shared scene's linear
//! values to display bytes, matching the PRC path's RGBA convention. Per-vertex colours, textures
//! and per-material lighting flags are not drawn yet.

use std::collections::HashMap;

use craft_mesh::{AlphaMode, Corner, Limits, Mat4, NONE, Scene};
use craft_prc::{Matrix, TriangleMesh};

use crate::assemble::{Budget, WorldMesh};
use crate::raster::channel;
use crate::{MAX_ASSEMBLED_TRIANGLES, MAX_ASSEMBLED_VERTICES, RenderError};

/// Read a U3D stream and assemble every mesh it places.
///
/// # Errors
/// [`RenderError::Mesh`] when the stream cannot be read or its scene is invalid;
/// [`RenderError::TooManyTriangles`] and [`RenderError::TooManyVertices`] past the assembly ceilings.
pub fn assemble_u3d(bytes: &[u8]) -> Result<Vec<WorldMesh>, RenderError> {
    let limits = assembly_limits();
    let scene = craft_mesh::u3d::read(bytes, &limits).map_err(mesh_error)?;
    assemble_scene_with(&scene, &limits)
}

/// Every mesh a `craft_mesh::Scene` places, in world coordinates and coloured by its material.
///
/// # Errors
/// [`RenderError::Mesh`] when the scene is invalid or its hierarchy cannot be walked;
/// [`RenderError::TooManyTriangles`] and [`RenderError::TooManyVertices`] past the assembly ceilings.
pub fn assemble_scene(scene: &Scene) -> Result<Vec<WorldMesh>, RenderError> {
    assemble_scene_with(scene, &assembly_limits())
}

fn assembly_limits() -> Limits {
    let mut limits = Limits::default();
    limits.max_vertices = MAX_ASSEMBLED_VERTICES;
    limits.max_triangles = MAX_ASSEMBLED_TRIANGLES;
    limits.max_nodes = limits.max_nodes.min(1 << 20);
    limits
}

fn mesh_error(error: craft_mesh::Error) -> RenderError {
    RenderError::Mesh(error.to_string())
}

fn assemble_scene_with(scene: &Scene, limits: &Limits) -> Result<Vec<WorldMesh>, RenderError> {
    scene.validate().map_err(mesh_error)?;
    let instances = scene.instances(limits).map_err(mesh_error)?;
    let mut budget = Budget::default();
    let mut out = Vec::new();
    for (index, world) in instances {
        let Some(mesh) = scene.meshes.get(index) else { continue };
        let matrix = matrix_of(&world);
        for part in &mesh.parts {
            let Some(placed) = part_mesh(mesh, part, &matrix) else { continue };
            let colour = colour_of(part.material.and_then(|material| scene.materials.get(material)));
            budget.spend(&placed)?;
            out.push(WorldMesh { mesh: placed, colour, triangle_colours: None });
        }
    }
    Ok(out)
}

/// One part of a scene mesh as a triangle mesh with compact per-corner pools, moved by `matrix`.
fn part_mesh(mesh: &craft_mesh::Mesh, part: &craft_mesh::Part, matrix: &Matrix) -> Option<TriangleMesh> {
    if part.corners.is_empty() {
        return None;
    }
    let has_normals = !mesh.normals.is_empty() && part.corners.iter().all(|c| c.normal != NONE && (c.normal as usize) < mesh.normals.len());
    let uv_set = mesh.uv_sets.first().filter(|set| part.corners.iter().all(|c| c.uv != NONE && (c.uv as usize) < set.len()));
    let mut out = TriangleMesh::default();
    let mut ids: HashMap<Corner, u32> = HashMap::new();
    let mut corner_normals: Vec<[u32; 3]> = Vec::new();
    let mut corner_uvs: Vec<Option<[u32; 3]>> = Vec::new();
    for face in part.triangles_in(&mesh.positions) {
        let mut corners = [0u32; 3];
        let mut valid = true;
        for (slot, corner) in corners.iter_mut().zip(face) {
            let key = Corner {
                position: corner.position,
                normal: if has_normals { corner.normal } else { NONE },
                uv: if uv_set.is_some() { corner.uv } else { NONE },
            };
            if let Some(&id) = ids.get(&key) {
                *slot = id;
                continue;
            }
            let Some(&position) = mesh.positions.get(corner.position as usize) else {
                valid = false;
                break;
            };
            let Ok(id) = u32::try_from(out.positions.len()) else {
                valid = false;
                break;
            };
            out.positions.push(position);
            if has_normals {
                let Some(&normal) = mesh.normals.get(corner.normal as usize) else {
                    valid = false;
                    break;
                };
                out.normals.push(normal);
            }
            if let Some(set) = uv_set {
                let Some(&[u, v]) = set.get(corner.uv as usize) else {
                    valid = false;
                    break;
                };
                out.uvs.push([f64::from(u), f64::from(v)]);
            }
            ids.insert(key, id);
            *slot = id;
        }
        if !valid {
            continue;
        }
        out.triangles.push(corners);
        if has_normals {
            corner_normals.push(corners);
        }
        if uv_set.is_some() {
            corner_uvs.push(Some(corners));
        }
    }
    if out.triangles.is_empty() {
        return None;
    }
    if has_normals {
        out.triangle_normals = corner_normals;
    }
    if uv_set.is_some() {
        out.triangle_uvs = vec![corner_uvs];
    }
    Some(out.transformed(matrix))
}

/// A `craft_mesh` column-major 4×4 transform as `craft_prc`'s row-major [`Matrix`].
fn matrix_of(world: &Mat4) -> Matrix {
    Matrix(std::array::from_fn(|row| std::array::from_fn(|col| world[col * 4 + row])))
}

/// A material's linear RGBA base colour as the display bytes the renderer draws, with its alpha
/// mode applied the way the renderer understands it: opaque, cut out, or blended.
fn colour_of(material: Option<&craft_mesh::Material>) -> Option<[u8; 4]> {
    let material = material?;
    let [r, g, b, a] = material.base_color;
    let rgb = [r, g, b].map(|c| channel(f64::from(craft_mesh::linear_to_srgb(clamp_unit(c))) * 255.0));
    let alpha = clamp_unit(a);
    let alpha = match material.alpha_mode {
        AlphaMode::Opaque => 1.0,
        AlphaMode::Mask(cutoff) => {
            if alpha < cutoff {
                0.0
            } else {
                1.0
            }
        }
        AlphaMode::Blend => alpha,
    };
    Some([rgb[0], rgb[1], rgb[2], channel(f64::from(alpha) * 255.0)])
}

fn clamp_unit(v: f32) -> f32 {
    if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 }
}

#[cfg(test)]
mod tests;
