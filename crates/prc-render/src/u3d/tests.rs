#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use craft_mesh::{Material, Mesh, Part, Scene};

fn triangle_corners() -> Vec<Corner> {
    (0..3).map(|i| Corner { position: i, normal: 0, uv: NONE }).collect()
}

fn triangle_scene(material: Option<Material>) -> Scene {
    let mut mesh = Mesh { name: "tri".into(), ..Mesh::default() };
    mesh.positions = vec![[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
    mesh.normals = vec![[0.0, 0.0, 1.0]];
    mesh.parts = vec![Part { material: material.as_ref().map(|_| 0), corners: triangle_corners(), ..Part::default() }];
    Scene::from_meshes(vec![mesh], material.into_iter().collect())
}

#[test]
fn a_part_becomes_a_coloured_world_mesh() {
    let scene = triangle_scene(Some(Material::plain("red", [1.0, 0.0, 0.0, 1.0])));
    let meshes = assemble_scene(&scene).unwrap();
    assert_eq!(meshes.len(), 1);
    assert_eq!(meshes[0].mesh.triangles, [[0, 1, 2]]);
    assert_eq!(meshes[0].colour, Some([255, 0, 0, 255]));
    assert_eq!(meshes[0].mesh.normals, [[0.0, 0.0, 1.0]; 3], "each corner vertex carries its normal");
    assert_eq!(meshes[0].mesh.triangle_normals, [[0, 1, 2]], "the corners keep their own normals");
    // A part without a material takes the renderer's default colour.
    assert_eq!(assemble_scene(&triangle_scene(None)).unwrap()[0].colour, None);
}

#[test]
fn material_colours_are_display_values_with_their_alpha_mode_applied() {
    let mut grey = Material::plain("grey", [0.5, 0.5, 0.5, 1.0]);
    assert_eq!(colour_of(Some(&grey)), Some([188, 188, 188, 255]));
    grey.alpha_mode = AlphaMode::Blend;
    grey.base_color[3] = 0.5;
    assert_eq!(colour_of(Some(&grey)), Some([188, 188, 188, 128]));
    grey.alpha_mode = AlphaMode::Mask(0.75);
    assert_eq!(colour_of(Some(&grey)), Some([188, 188, 188, 0]), "below the cutoff it is not drawn");
    grey.alpha_mode = AlphaMode::Mask(0.25);
    assert_eq!(colour_of(Some(&grey)), Some([188, 188, 188, 255]), "above the cutoff it is opaque");
    assert_eq!(colour_of(None), None);
}

#[test]
fn a_node_transform_moves_the_mesh_and_mirrors_keep_their_outside() {
    let mut scene = triangle_scene(None);
    scene.nodes[0].transform[12] = 3.0;
    let moved = assemble_scene(&scene).unwrap();
    assert_eq!(moved[0].mesh.positions[0], [3.0, 0.0, 0.0]);
    assert_eq!(moved[0].mesh.triangles, [[0, 1, 2]]);
    scene.nodes[0].transform[0] = -1.0;
    scene.nodes[0].transform[12] = 0.0;
    let mirrored = assemble_scene(&scene).unwrap();
    assert_eq!(mirrored[0].mesh.positions[1], [-2.0, 0.0, 0.0]);
    assert_eq!(mirrored[0].mesh.triangles, [[0, 2, 1]], "a mirror reverses the winding");
}

#[test]
fn an_invalid_scene_is_an_error() {
    let mut scene = triangle_scene(None);
    scene.meshes[0].parts[0].corners[0].position = 99;
    assert!(matches!(assemble_scene(&scene), Err(RenderError::Mesh(_))));
}

#[test]
fn a_damaged_u3d_stream_is_an_error_not_a_panic() {
    for bytes in [&b"not a U3D file"[..], b"U3D\0", &[0; 64][..]] {
        let error = assemble_u3d(bytes).unwrap_err();
        assert!(matches!(error, RenderError::Mesh(_)), "{error}");
    }
}
