#![allow(clippy::unwrap_used)]

use super::*;

fn triangle() -> TriangleMesh {
    let mut m = TriangleMesh::default();
    m.positions = vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
    m.triangles = vec![[0, 1, 2]];
    m
}

#[test]
fn a_placement_moves_its_mesh_into_the_world() {
    let mut shift = Matrix::IDENTITY;
    shift.0[0][3] = 5.0;
    shift.0[2][3] = -2.0;
    let placed = place(&triangle(), &shift, Some([1, 2, 3, 255]), None);
    assert_eq!(placed.mesh.positions, [[5.0, 0.0, -2.0], [6.0, 0.0, -2.0], [5.0, 1.0, -2.0]]);
    assert_eq!(placed.colour, Some([1, 2, 3, 255]));
    // A mirror keeps the triangle facing the same way round.
    let mut mirror = Matrix::IDENTITY;
    mirror.0[0][0] = -1.0;
    assert_eq!(place(&triangle(), &mirror, None, None).mesh.triangles, [[0, 2, 1]]);
}

#[test]
fn a_triangle_colour_wins_over_the_mesh_colour() {
    let mut m = place(&triangle(), &Matrix::IDENTITY, Some([9, 9, 9, 255]), Some(vec![Some([1, 1, 1, 255]), None]));
    m.mesh.triangles.push([0, 2, 1]);
    m.mesh.triangles.push([1, 2, 0]);
    assert_eq!(m.colour_of(0), Some([1, 1, 1, 255]));
    assert_eq!(m.colour_of(1), Some([9, 9, 9, 255]), "an unstyled face takes the mesh's colour");
    assert_eq!(m.colour_of(2), Some([9, 9, 9, 255]), "past the list too");
    assert_eq!(WorldMesh::new(triangle()).colour_of(0), None);
}

#[test]
fn colours_are_clamped_into_bytes() {
    let [r, g, b, a] = [0.0, 1.0, 0.5, 2.0];
    let mut c = Rgba::default();
    (c.r, c.g, c.b, c.a) = (r, g, b, a);
    assert_eq!(bytes(c), [0, 255, 128, 255]);
    c.r = f64::NAN;
    c.g = -3.0;
    assert_eq!(bytes(c)[..2], [0, 0]);
}

#[test]
fn the_triangle_budget_is_shared_and_refuses_past_the_ceiling() {
    let mut b = Budget { triangles: MAX_ASSEMBLED_TRIANGLES - 1, vertices: 0 };
    assert!(b.spend(&triangle()).is_ok());
    assert_eq!(b.spend(&triangle()), Err(RenderError::TooManyTriangles));
    let mut b = Budget { triangles: usize::MAX, vertices: 0 };
    assert_eq!(b.spend(&triangle()), Err(RenderError::TooManyTriangles));
}

#[test]
fn the_vertex_budget_counts_positions_normals_and_uvs() {
    let mut heavy = triangle();
    heavy.normals = vec![[0.0, 0.0, 1.0]; 2];
    heavy.uvs = vec![[0.0; 2]; 4];
    let mut b = Budget::default();
    b.spend(&heavy).unwrap();
    assert_eq!((b.triangles, b.vertices), (1, 9));
    // One triangle over many vertices: the triangle ceiling alone would let it through.
    let mut b = Budget { triangles: 0, vertices: MAX_ASSEMBLED_VERTICES - 8 };
    assert_eq!(b.spend(&heavy), Err(RenderError::TooManyVertices));
    assert_eq!((b.triangles, b.vertices), (0, MAX_ASSEMBLED_VERTICES - 8), "a refused mesh spends nothing");
    let mut b = Budget { triangles: 0, vertices: usize::MAX };
    assert_eq!(b.spend(&triangle()), Err(RenderError::TooManyVertices));
}

fn item<'a>(fs: usize, tess: usize, x: f64, colour: Option<Rgba>) -> Item<'a> {
    let mut matrix = Matrix::IDENTITY;
    matrix.0[0][3] = x;
    Item { placement: None, file_structure: fs, tessellation: tess, matrix, colour, triangle_colours: Box::new(|_| None) }
}

#[test]
fn each_placement_draws_its_tessellation_where_and_in_the_colour_the_tree_says() {
    let tessellations = vec![vec![Tessellation::Mesh(triangle())]];
    let mut red = Rgba::default();
    red.r = 1.0;
    red.a = 1.0;
    // Two occurrences of one tessellation at different places, one coloured.
    let items = [item(0, 0, 3.0, Some(red)), item(0, 0, -4.0, None)];
    let (mut budget, mut out) = (Budget::default(), Vec::new());
    place_items(&tessellations, items, &mut budget, &mut out).unwrap();
    assert_eq!(out.len(), 2);
    assert_eq!(out[0].mesh.positions, [[3.0, 0.0, 0.0], [4.0, 0.0, 0.0], [3.0, 1.0, 0.0]]);
    assert_eq!(out[0].colour, Some([255, 0, 0, 255]));
    assert_eq!(out[1].mesh.positions, [[-4.0, 0.0, 0.0], [-3.0, 0.0, 0.0], [-4.0, 1.0, 0.0]]);
    assert_eq!(out[1].colour, None);
    assert_eq!(budget.triangles, 2, "each occurrence spends its triangles");
}

#[test]
fn a_placement_naming_a_missing_tessellation_is_malformed() {
    let tessellations = vec![vec![Tessellation::Mesh(triangle())]];
    for (fs, tess) in [(1, 0), (0, 7)] {
        let (mut budget, mut out) = (Budget::default(), Vec::new());
        let r = place_items(&tessellations, [item(fs, tess, 0.0, None)], &mut budget, &mut out);
        assert!(matches!(r, Err(RenderError::Model(craft_prc::PrcError::Malformed(_)))), "{fs}/{tess}: {r:?}");
    }
}

#[test]
fn a_placement_past_the_triangle_budget_is_an_error() {
    let tessellations = vec![vec![Tessellation::Mesh(triangle())]];
    let (mut budget, mut out) = (Budget { triangles: MAX_ASSEMBLED_TRIANGLES, vertices: 0 }, Vec::new());
    let r = place_items(&tessellations, [item(0, 0, 0.0, None)], &mut budget, &mut out);
    assert!(matches!(r, Err(RenderError::TooManyTriangles)));
    assert!(out.is_empty());
}

#[test]
fn decoding_stops_at_the_structure_that_passes_the_ceiling() {
    let pulled = std::cell::Cell::new(0);
    let structures = std::iter::repeat_with(|| {
        pulled.set(pulled.get() + 1);
        Ok(vec![Tessellation::Mesh(triangle())])
    })
    .take(3);
    let nearly_full = Budget { triangles: MAX_ASSEMBLED_TRIANGLES - 1, vertices: 0 };
    assert_eq!(decode(structures, nearly_full).err(), Some(RenderError::TooManyTriangles));
    assert_eq!(pulled.get(), 2, "the third structure is never decoded");
}

/// `decode` fed `per_structure` for each of three structures, with room for one structure and
/// less than a second: the second must fail, and the third must never be pulled.
fn assert_stops_at_the_second(per_structure: impl Fn() -> Vec<Tessellation>, one_structure: usize) {
    let pulled = std::cell::Cell::new(0);
    let structures = std::iter::repeat_with(|| {
        pulled.set(pulled.get() + 1);
        Ok(per_structure())
    })
    .take(3);
    let room_for_one = Budget { triangles: 0, vertices: MAX_ASSEMBLED_VERTICES - one_structure - 1 };
    assert_eq!(decode(structures, room_for_one).err(), Some(RenderError::TooManyVertices));
    assert_eq!(pulled.get(), 2, "the third structure is never decoded");
}

/// A wire of `polylines`, each point coloured as `colours` says.
fn wire(polylines: Vec<Vec<[f64; 3]>>, colours: Vec<Vec<[u8; 4]>>) -> Tessellation {
    let mut wire = craft_prc::WireTessellation::default();
    (wire.polylines, wire.colours) = (polylines, colours);
    Tessellation::Wire(wire)
}

#[test]
fn the_points_of_a_wire_count_towards_the_vertex_ceiling() {
    // Far more points than the slots and headers cost, so only the charge for points stops this.
    let structure = || vec![wire(vec![vec![[0.0; 3]; 600], vec![[0.0; 3]; 400]], Vec::new()), Tessellation::Markup];
    assert_stops_at_the_second(structure, 2 * SLOT_VERTICES + 2 * POLYLINE_VERTICES + 1000);
}

#[test]
fn empty_polylines_count_towards_the_vertex_ceiling() {
    let structure = || vec![wire(vec![Vec::new(); 1000], Vec::new())];
    assert_stops_at_the_second(structure, SLOT_VERTICES + 1000 * POLYLINE_VERTICES);
}

#[test]
fn the_colours_of_a_wire_count_towards_the_vertex_ceiling() {
    // One polyline of 600 points and its 600 colours, which weigh what 100 points do. The points
    // always cost more than their colours, so this checks the exact cost of one structure.
    let cost = SLOT_VERTICES + 2 * POLYLINE_VERTICES + 600 + 100;
    let with_room = |room: usize| {
        let structure = vec![wire(vec![vec![[0.0; 3]; 600]], vec![vec![[0; 4]; 600]])];
        decode([Ok(structure)], Budget { triangles: 0, vertices: MAX_ASSEMBLED_VERTICES - room })
    };
    assert!(with_room(cost).is_ok());
    assert_eq!(with_room(cost - 1).err(), Some(RenderError::TooManyVertices));
}

#[test]
fn markups_count_towards_the_vertex_ceiling() {
    let markups = || vec![Tessellation::Markup; 1000];
    assert_stops_at_the_second(markups, 1000 * SLOT_VERTICES);
}

/// A PRC file whose root "Assembly" holds parts "Left" and "Right", one triangle each at z = 0,
/// facing +z, with centres four units apart along x.
fn two_part_assembly() -> Vec<u8> {
    use craft_prc::{MeshScene, SceneMesh, SceneNode, ScenePrimitive, write_prc};
    let mesh = |x: f64| SceneMesh {
        name: None,
        primitives: vec![ScenePrimitive {
            positions: vec![[x - 1.0, -1.0, 0.0], [x + 1.0, -1.0, 0.0], [x, 1.0, 0.0]],
            triangles: vec![[0, 1, 2]],
            ..ScenePrimitive::default()
        }],
    };
    let node = |name: &str, mesh: Option<usize>, children: Vec<usize>| SceneNode { name: Some(name.into()), matrix: None, mesh, children };
    let scene = MeshScene {
        nodes: vec![node("Assembly", None, vec![1, 2]), node("Left", Some(0), vec![]), node("Right", Some(1), vec![])],
        roots: vec![0],
        meshes: vec![mesh(-2.0), mesh(2.0)],
        units_in_mm: 1.0,
        ..MeshScene::default()
    };
    write_prc(&scene).unwrap().prc
}

/// The centre of a mesh's first triangle.
fn centre(m: &WorldMesh) -> [f64; 3] {
    let [a, b, c] = m.mesh.triangles[0].map(|i| m.mesh.positions[i as usize]);
    [0, 1, 2].map(|k| (a[k] + b[k] + c[k]) / 3.0)
}

#[test]
fn a_pick_on_each_part_of_an_assembly_names_that_part_and_not_the_assembly() {
    let prc = PrcFile::parse(&two_part_assembly()).unwrap();
    let meshes = assemble(&prc).unwrap();
    let nodes = prc.model_tree().unwrap();
    assert_eq!(meshes.len(), 2);
    let mut named = Vec::new();
    for m in &meshes {
        let [x, y, z] = centre(m);
        let ray = crate::Ray { origin: [x, y, z + 10.0], direction: [0.0, 0.0, -1.0], min_distance: f64::NEG_INFINITY };
        let hit = crate::pick(&meshes, &ray).unwrap();
        let placement = meshes[hit.mesh].placement.unwrap();
        let part = part_of(&nodes, placement).unwrap();
        named.push(nodes[part].label());
    }
    named.sort();
    assert_eq!(named, ["Left", "Right"], "each part names itself, never the assembly above it");
}
