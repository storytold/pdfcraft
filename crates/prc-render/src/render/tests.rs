#![allow(clippy::unwrap_used, clippy::panic, clippy::unreachable)]

use super::*;

fn mesh(positions: Vec<[f64; 3]>, triangles: Vec<[u32; 3]>) -> TriangleMesh {
    let mut m = TriangleMesh::default();
    m.positions = positions;
    m.triangles = triangles;
    m
}

fn quad_mesh(z: f64, half: f64, tilt: f64) -> TriangleMesh {
    mesh(vec![[-half, -half, z - tilt], [half, -half, z + tilt], [half, half, z + tilt], [-half, half, z - tilt]], vec![[0, 1, 2], [0, 2, 3]])
}

fn quad(z: f64, half: f64, tilt: f64) -> WorldMesh {
    WorldMesh::new(quad_mesh(z, half, tilt))
}

fn painted(m: WorldMesh, colour: Option<[u8; 4]>) -> WorldMesh {
    WorldMesh { colour, ..m }
}

fn ortho(height: f64) -> Camera {
    Camera { eye: [0.0, 0.0, 10.0], target: [0.0, 0.0, 0.0], up: [0.0, 1.0, 0.0], projection: Projection::Orthographic { height }, near: None }
}

fn small() -> RenderOptions {
    RenderOptions { width: 40, height: 40, ..RenderOptions::default() }
}

fn pixel(image: &Image, x: u32, y: u32) -> [u8; 4] {
    let i = (y * image.width + x) as usize * 4;
    image.rgba[i..i + 4].try_into().unwrap()
}

#[test]
fn a_facing_square_fills_the_middle_and_leaves_the_corners() {
    let image = render(&[quad(0.0, 1.0, 0.0)], &ortho(4.0), &small()).unwrap();
    assert_eq!(pixel(&image, 20, 20), [190, 192, 200, 255]);
    assert_eq!(pixel(&image, 1, 1), [255, 255, 255, 255]);
    // Half the view height is covered: pixels 10..30.
    assert_eq!(pixel(&image, 10, 20)[0], 190);
    assert_eq!(pixel(&image, 9, 20)[0], 255);
}

#[test]
fn stored_normals_shade_smoothly_across_a_flat_square() {
    let mut m = quad_mesh(0.0, 1.0, 0.0);
    let s = 3f64.sqrt() / 2.0;
    // The left corners lean 60° away from the viewer; the right face it.
    m.normals = vec![[s, 0.0, 0.5], [0.0, 0.0, 2.0]];
    m.triangle_normals = vec![[0, 1, 1], [0, 1, 0]];
    let image = render(&[WorldMesh::new(m.clone())], &ortho(4.0), &small()).unwrap();
    let red = |x| pixel(&image, x, 20)[0];
    assert!(red(11) < red(20) && red(20) < red(29), "{} {} {}", red(11), red(20), red(29));
    // Shade 0.3 + 0.7 cos θ at the edges: 0.65 left, 1.0 right.
    assert!((i32::from(red(10)) - 128).abs() <= 4, "{}", red(10));
    assert!(red(29) >= 186);
    m.normals.clear();
    m.triangle_normals.clear();
    let flat = render(&[WorldMesh::new(m)], &ortho(4.0), &small()).unwrap();
    assert_eq!(pixel(&flat, 11, 20), pixel(&flat, 29, 20));
}

#[test]
fn the_nearer_surface_hides_the_farther_whatever_the_order() {
    let far = quad(-1.0, 2.0, 1.0);
    let near = quad(1.0, 0.5, 0.0);
    for meshes in [[far.clone(), near.clone()], [near, far]] {
        let image = render(&meshes, &ortho(8.0), &small()).unwrap();
        assert_eq!(pixel(&image, 20, 20), [190, 192, 200, 255]);
        assert!(pixel(&image, 20, 12)[0] < 190, "the tilted far square is darker");
    }
}

const RED: Option<[u8; 4]> = Some([255, 0, 0, 255]);
const GLASS: Option<[u8; 4]> = Some([0, 0, 255, 102]);

/// Glass (40% blue) in front of red blends whichever is listed first, glass behind red is hidden,
/// a clear mesh draws nothing, and a mesh with no colour takes the options' colour.
#[test]
fn meshes_draw_in_their_own_colours_and_glass_blends() {
    let unlit = RenderOptions { lighting: Lighting::Unlit, ..small() };
    let at_middle = |meshes: &[(f64, Option<[u8; 4]>)]| {
        let meshes: Vec<WorldMesh> = meshes.iter().map(|&(z, c)| painted(quad(z, 1.0, 0.0), c)).collect();
        pixel(&render(&meshes, &ortho(4.0), &unlit).unwrap(), 20, 20)
    };
    assert_eq!(at_middle(&[(1.0, GLASS), (-1.0, RED)]), [153, 0, 102, 255]);
    assert_eq!(at_middle(&[(-1.0, RED), (1.0, GLASS)]), [153, 0, 102, 255]);
    assert_eq!(at_middle(&[(-1.0, GLASS), (1.0, RED)]), [255, 0, 0, 255]);
    assert_eq!(at_middle(&[(1.0, Some([0, 0, 255, 0])), (-1.0, RED)]), [255, 0, 0, 255]);
    assert_eq!(at_middle(&[(1.0, None)]), [190, 192, 200, 255]);
    assert_eq!(at_middle(&[(2.0, GLASS), (1.0, GLASS), (-1.0, RED)]), [92, 0, 163, 255], "glass does not hide glass");
    let clear = RenderOptions { background: [0, 0, 0, 0], ..unlit };
    let image = render(&[painted(quad(1.0, 1.0, 0.0), GLASS)], &ortho(4.0), &clear).unwrap();
    assert_eq!(pixel(&image, 20, 20), [0, 0, 255, 102], "glass over nothing");
}

#[test]
fn a_triangle_colour_overrides_its_mesh_colour() {
    let mut m = painted(quad(0.0, 1.0, 0.0), RED);
    // The lower-right triangle is green; the upper-left keeps the mesh's red.
    m.triangle_colours = Some(vec![Some([0, 255, 0, 255]), None]);
    let unlit = RenderOptions { lighting: Lighting::Unlit, ..small() };
    let image = render(&[m], &ortho(4.0), &unlit).unwrap();
    assert_eq!(pixel(&image, 25, 25), [0, 255, 0, 255]);
    assert_eq!(pixel(&image, 14, 14), [255, 0, 0, 255]);
}

#[test]
fn each_edge_bounds_a_triangle() {
    let tri = WorldMesh::new(mesh(vec![[-1.0, -1.0, 0.0], [1.0, -1.0, 0.0], [0.0, 1.0, 0.0]], vec![[0, 1, 2]]));
    let image = render(&[tri], &ortho(4.0), &small()).unwrap();
    assert_ne!(pixel(&image, 20, 25)[0], 255);
    // Just past each edge: below the base, left and right of the apex.
    for (x, y) in [(20, 31), (13, 15), (27, 15)] {
        assert_eq!(pixel(&image, x, y)[0], 255, "({x},{y})");
    }
}

#[test]
fn a_face_turned_away_is_still_drawn() {
    let mut back = quad_mesh(0.0, 1.0, 0.0);
    for t in &mut back.triangles {
        t.swap(1, 2);
    }
    let image = render(&[WorldMesh::new(back)], &ortho(4.0), &small()).unwrap();
    assert_eq!(pixel(&image, 20, 20), [190, 192, 200, 255]);
}

#[test]
fn perspective_clips_what_is_behind_the_camera() {
    let camera = Camera { projection: Projection::Perspective { fov_y: 60.0 }, ..ortho(1.0) };
    let image = render(&[quad(20.0, 1.0, 0.0)], &camera, &small()).unwrap();
    assert!(image.rgba.chunks(4).all(|p| p == [255, 255, 255, 255]));
    // A floor running from behind the camera to beyond the target.
    let floor = WorldMesh::new(mesh(vec![[-5.0, -1.0, 20.0], [5.0, -1.0, 20.0], [0.0, -1.0, -20.0]], vec![[0, 1, 2]]));
    let image = render(&[floor], &camera, &small()).unwrap();
    assert_ne!(pixel(&image, 20, 38), [255, 255, 255, 255]);
    assert_eq!(pixel(&image, 20, 2), [255, 255, 255, 255]);
}

#[test]
fn a_fitted_camera_frames_the_model() {
    // Depth matters in perspective: the nearer square looks larger.
    let meshes = [quad(3.0, 3.0, 0.0), quad(-3.0, 3.0, 0.0)];
    let bounds = Bounds::of(&meshes).unwrap();
    for perspective in [true, false] {
        let camera = Camera::fit(&bounds, [0.0, 0.0, -1.0], [0.0, 1.0, 0.0], perspective, 2.0).unwrap();
        let image = render(&meshes, &camera, &RenderOptions { width: 80, height: 40, ..RenderOptions::default() }).unwrap();
        assert_ne!(pixel(&image, 40, 20)[0], 255);
        // Nothing drawn touches the image border.
        for x in 0..80 {
            assert_eq!(pixel(&image, x, 0)[0], 255);
            assert_eq!(pixel(&image, x, 39)[0], 255);
        }
    }
}

#[test]
fn a_mesh_fit_ignores_empty_box_corners() {
    // A thin strip along the box's diagonal: seen across the diagonal, the box is as tall as it
    // is wide, the strip is not.
    let meshes = [WorldMesh::new(mesh(vec![[0.0, 0.0, 0.0], [10.0, 10.0, 0.0], [10.0, 10.01, 0.0]], vec![[0, 1, 2]]))];
    let (dir, up) = ([0.0, 0.0, -1.0], [1.0, -1.0, 0.0]);
    let height = |c: Camera| match c.projection {
        Projection::Orthographic { height } => height,
        Projection::Perspective { .. } => unreachable!(),
    };
    let boxed = height(Camera::fit(&Bounds::of(&meshes).unwrap(), dir, up, false, 2.0).unwrap());
    let tight = height(Camera::fit_meshes(&meshes, dir, up, false, 2.0).unwrap());
    assert!((boxed / tight - 2.0).abs() < 0.01, "{boxed} vs {tight}");
    let near = Camera::fit_meshes(&meshes, dir, up, true, 2.0).unwrap();
    let far = Camera::fit(&Bounds::of(&meshes).unwrap(), dir, up, true, 2.0).unwrap();
    assert!(length(sub(near.eye, near.target)) < 0.6 * length(sub(far.eye, far.target)));

    // Lopsided in its box: the limiting vertex sits exactly on the margin, measured from the
    // re-centred target. Narrow (width limits) and wide (height limits).
    let tri = WorldMesh::new(mesh(vec![[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [1.0, 2.0, 1.0]], vec![[0, 1, 2]]));
    for aspect in [0.5, 3.0] {
        let c = Camera::fit_meshes(std::slice::from_ref(&tri), [0.0, 0.3, -1.0], [1.0, 1.0, 0.0], true, aspect).unwrap();
        let [right, upward, forward] = c.basis().unwrap();
        let ty = 15f64.to_radians().tan() / FIT_MARGIN;
        let fill = tri
            .mesh
            .positions
            .iter()
            .map(|&p| {
                let r = sub(p, c.eye);
                (dot(r, right).abs() / (ty * aspect)).max(dot(r, upward).abs() / ty) / dot(r, forward)
            })
            .fold(0.0, f64::max);
        assert!((fill - 1.0).abs() < 1e-6, "aspect {aspect}: {fill}");
    }
}

#[test]
fn a_fitted_camera_fills_the_tighter_axis() {
    let drawn = |image: &Image, horizontal: bool, line: u32| {
        let n = if horizontal { image.width } else { image.height };
        (0..n)
            .filter(|&i| {
                let (x, y) = if horizontal { (i, line) } else { (line, i) };
                pixel(image, x, y)[0] != 255
            })
            .count()
    };
    // Height-limited: a 6 x 6 square in an 80 x 40 image.
    let square = [quad(0.0, 3.0, 0.0)];
    // Width-limited and off-origin: a 10 x 1 strip in a 40 x 40 image.
    let strip = [WorldMesh::new(mesh(vec![[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [10.0, 1.0, 0.0], [0.0, 1.0, 0.0]], vec![[0, 1, 2], [0, 2, 3]]))];
    for perspective in [true, false] {
        let fit =
            |meshes: &[WorldMesh], aspect| Camera::fit(&Bounds::of(meshes).unwrap(), [0.0, 0.0, -1.0], [0.0, 1.0, 0.0], perspective, aspect).unwrap();
        let wide = RenderOptions { width: 80, height: 40, ..RenderOptions::default() };
        let rows = drawn(&render(&square, &fit(&square, 2.0), &wide).unwrap(), false, 40);
        assert!((34..=37).contains(&rows), "{perspective}: {rows} of 40 rows");
        let image = render(&strip, &fit(&strip, 1.0), &small()).unwrap();
        let cols = drawn(&image, true, 20);
        assert!((34..=37).contains(&cols), "{perspective}: {cols} of 40 columns");
        // Centred: the margins differ by at most a pixel.
        let left = (0..40).take_while(|&x| pixel(&image, x, 20)[0] == 255).count();
        assert!(left.abs_diff(40 - cols - left) <= 1, "{perspective}: left {left}");
    }
}

#[test]
fn bad_sizes_and_cameras_are_refused() {
    let m = [quad(0.0, 1.0, 0.0)];
    let size = |width, height| RenderOptions { width, height, ..RenderOptions::default() };
    assert!(matches!(render(&m, &ortho(1.0), &size(0, 10)), Err(RenderError::Size { .. })));
    assert!(matches!(render(&m, &ortho(1.0), &size(10_000, 10_000)), Err(RenderError::Size { .. })));
    let bad = [
        Camera { eye: [0.0; 3], target: [0.0; 3], ..ortho(1.0) },
        Camera { up: [0.0, 0.0, 1.0], ..ortho(1.0) },
        Camera { projection: Projection::Perspective { fov_y: 180.0 }, ..ortho(1.0) },
        Camera { projection: Projection::Perspective { fov_y: f64::NAN }, ..ortho(1.0) },
        Camera { projection: Projection::Perspective { fov_y: 1e-310 }, ..ortho(1.0) },
        ortho(0.0),
        ortho(f64::INFINITY),
    ];
    for camera in bad {
        assert!(matches!(render(&m, &camera, &small()), Err(RenderError::Camera(_))), "{camera:?}");
    }
    let b = Bounds::of(&m).unwrap();
    assert!(Camera::fit(&b, [0.0; 3], [0.0, 1.0, 0.0], true, 1.0).is_err());
    assert!(Camera::fit(&b, [0.0, 0.0, 1.0], [0.0, 1.0, 0.0], true, 0.0).is_err());
    assert!(Camera::fit_meshes(&[], [0.0, 0.0, 1.0], [0.0, 1.0, 0.0], true, 1.0).is_err());
}

#[test]
fn non_finite_and_missing_vertices_are_skipped() {
    let m = WorldMesh::new(mesh(vec![[0.0, 0.0, 0.0], [f64::NAN, 0.0, 0.0], [0.0, 1.0, 0.0]], vec![[0, 1, 2], [0, 2, 9], [0, 2, u32::MAX]]));
    let image = render(std::slice::from_ref(&m), &ortho(4.0), &small()).unwrap();
    assert!(image.rgba.chunks(4).all(|p| p == [255, 255, 255, 255]));
    // No triangle can be drawn, so none frames the model.
    assert_eq!(Bounds::of(&[m]), None);
}

#[test]
fn unlit_draws_the_plain_colour_and_the_headlight_shades_by_angle() {
    let lit = |lighting, tilt| {
        let image = render(&[quad(0.0, 1.0, tilt)], &ortho(4.0), &RenderOptions { lighting, ..small() }).unwrap();
        pixel(&image, 20, 20)
    };
    assert_eq!(lit(Lighting::Headlight, 0.0), [190, 192, 200, 255]);
    // Tilted 45°: 0.3 + 0.7 cos 45° ≈ 0.795 of the colour.
    assert_eq!(lit(Lighting::Headlight, 1.0), [151, 153, 159, 255]);
    assert_eq!(lit(Lighting::Unlit, 1.0), [190, 192, 200, 255]);
}

#[test]
fn a_huge_square_is_drawn() {
    // Its edges' cross product (about 1e320) overflows unless they are scaled first.
    let image = render(&[quad(0.0, 1e160, 0.0)], &ortho(4e160), &small()).unwrap();
    assert_eq!(pixel(&image, 20, 20), [190, 192, 200, 255]);
    assert_eq!(pixel(&image, 1, 1), [255, 255, 255, 255]);
}

#[test]
fn a_camera_very_far_away_still_draws() {
    let camera =
        Camera { eye: [0.0, 0.0, 1e200], target: [0.0; 3], up: [0.0, 1.0, 0.0], projection: Projection::Perspective { fov_y: 30.0 }, near: None };
    let image = render(&[quad(0.0, 1e199, 0.0)], &camera, &small()).unwrap();
    // The headlight meets the square almost head-on at the centre pixel.
    let [r, _, _, a] = pixel(&image, 20, 20);
    assert!((185..=190).contains(&r) && a == 255, "{:?}", pixel(&image, 20, 20));
}

#[test]
fn the_centre_of_a_box_near_the_largest_float_is_finite() {
    let b = Bounds { min: [1e308; 3], max: [1.5e308; 3] };
    assert!(b.centre().iter().all(|c| c.is_finite()), "{:?}", b.centre());
}

#[test]
fn a_triangle_that_is_not_drawn_does_not_widen_the_box() {
    // The second triangle has a non-finite corner, so its finite far corner is not drawn either.
    let m = mesh(vec![[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [f64::NAN, 0.0, 0.0], [1e6, 0.0, 0.0]], vec![[0, 1, 2], [3, 4, 0]]);
    let b = Bounds::of(&[WorldMesh::new(m)]).unwrap();
    assert_eq!(b.max, [1.0, 1.0, 0.0]);
}

#[test]
fn a_fully_transparent_triangle_does_not_widen_the_box_or_the_fit() {
    // The far triangle is clear, so the camera frames the near one as if it were alone.
    let m = mesh(vec![[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [1e6, 0.0, 0.0], [1e6, 1.0, 0.0]], vec![[0, 1, 2], [3, 4, 1]]);
    let clear = WorldMesh { triangle_colours: Some(vec![None, Some([0, 0, 0, 0])]), ..WorldMesh::new(m.clone()) };
    assert_eq!(Bounds::of(std::slice::from_ref(&clear)).unwrap().max, [1.0, 1.0, 0.0]);
    let alone = WorldMesh::new(mesh(m.positions, vec![[0, 1, 2]]));
    let fit = |w: &WorldMesh| Camera::fit_meshes(std::slice::from_ref(w), [0.0, 0.0, -1.0], [0.0, 1.0, 0.0], true, 1.0).unwrap();
    assert_eq!(fit(&clear), fit(&alone));
    // A whole mesh painted clear is not framed either.
    assert_eq!(
        Bounds::of(&[painted(WorldMesh::new(mesh(vec![[0.0; 3], [9.0, 0.0, 0.0], [0.0, 9.0, 0.0]], vec![[0, 1, 2]])), Some([1, 2, 3, 0]))]),
        None
    );
}

#[test]
fn a_small_model_far_from_the_origin_can_be_fitted() {
    let (o, d) = (1e16, 4.0);
    let m = mesh(vec![[o, o, o], [o + d, o, o], [o, o + d, o]], vec![[0, 1, 2]]);
    let camera = Camera::fit_meshes(&[WorldMesh::new(m)], [1.0, 1.0, 1.0], [0.0, 1.0, 0.0], false, 1.0);
    assert!(camera.is_ok(), "{camera:?}");
}

#[test]
fn a_triangle_whose_edges_overflow_is_drawn() {
    // Its corners are finite but 2e308 apart, so the plain edge differences are infinite.
    let m = mesh(vec![[-1e308, -1e308, 0.0], [1e308, -1e308, 0.0], [0.0, 1e308, 0.0]], vec![[0, 1, 2]]);
    let image = render(&[WorldMesh::new(m)], &ortho(1e308), &small()).unwrap();
    assert_eq!(pixel(&image, 20, 20), [190, 192, 200, 255]);
}

#[test]
fn an_on_screen_triangle_is_drawn_when_projecting_it_would_overflow() {
    let wide = RenderOptions { width: 30, height: 10, ..RenderOptions::default() };
    let drawn = |image: &Image| image.rgba.chunks(4).filter(|px| px != &[255, 255, 255, 255]).count();
    // A tiny field of view: x times the focal length (about 1.1e300) overflows, though x over z does not.
    let camera =
        Camera { eye: [0.0; 3], target: [0.0, 0.0, 1e308], up: [0.0, 1.0, 0.0], projection: Projection::Perspective { fov_y: 1e-298 }, near: None };
    let far = mesh(vec![[1.5e8, -3e7, 1e308], [2.5e8, -3e7, 1e308], [2e8, 3e7, 1e308]], vec![[0, 1, 2]]);
    assert!(drawn(&render(&[WorldMesh::new(far)], &camera, &wide).unwrap()) > 0);
    // Half the orthographic height times the aspect ratio overflows.
    let big = mesh(vec![[-5e307, -5e307, 0.0], [5e307, -5e307, 0.0], [0.0, 5e307, 0.0]], vec![[0, 1, 2]]);
    assert_eq!(pixel(&render(&[WorldMesh::new(big)], &ortho(1.5e308), &wide).unwrap(), 15, 5), [190, 192, 200, 255]);
}

/// Looking down -z from 10 units above the origin, y up.
const LOOK_DOWN: [f64; 12] = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, -1.0, 0.0, 0.0, 10.0];

#[test]
fn a_saved_orthographic_view_spans_one_over_its_scale_across_its_side() {
    // A 200 x 100 annotation: 4 units span its shorter side (the height) at scale 0.25.
    let lens = ViewLens::Orthographic { scale: 0.25, side: ViewSide::Min };
    let cam = Camera::from_view(LOOK_DOWN, 10.0, lens, [200.0, 100.0], [0.0; 3]).unwrap();
    assert_eq!((cam.eye, cam.target, cam.up), ([0.0, 0.0, 10.0], [0.0; 3], [0.0, 1.0, 0.0]));
    assert_eq!(cam.projection, Projection::Orthographic { height: 4.0 });
    // Relative to the width, 4 units span 200, so 2 span the height.
    let wide = Camera::from_view(LOOK_DOWN, 10.0, ViewLens::Orthographic { scale: 0.25, side: ViewSide::Width }, [200.0, 100.0], [0.0; 3]).unwrap();
    assert_eq!(wide.projection, Projection::Orthographic { height: 2.0 });
    // A unit square at the origin then fills a quarter of a 100-pixel-high image.
    let square = WorldMesh::new(quad_mesh(0.0, 0.5, 0.0));
    let img = render(&[square], &cam, &RenderOptions { width: 200, height: 100, ..RenderOptions::default() }).unwrap();
    assert_ne!(pixel(&img, 110, 50), [255, 255, 255, 255]);
    assert_eq!(pixel(&img, 115, 50), [255, 255, 255, 255]);
}

#[test]
fn a_saved_perspective_view_converts_its_field_of_view_to_the_height() {
    // 90 degrees across the width of a 2:1 annotation is 2·atan(0.5) across its height.
    let lens = ViewLens::Perspective { fov: 90.0, side: ViewSide::Width };
    let cam = Camera::from_view(LOOK_DOWN, 0.0, lens, [2.0, 1.0], [0.0, 0.0, -5.0]).unwrap();
    let Projection::Perspective { fov_y } = cam.projection else { panic!("perspective") };
    assert!((fov_y - 2.0 * 0.5f64.atan().to_degrees()).abs() < 1e-9);
    // With no centre of orbit it looks as far as the fallback lies along its axis.
    assert_eq!(cam.target, [0.0, 0.0, -5.0]);
}

#[test]
fn a_far_centre_of_orbit_does_not_clip_a_model_near_the_eye() {
    // The model lies 1 unit ahead; a centre of orbit 100,000 ahead would put the near plane at 10.
    let lens = ViewLens::Perspective { fov: 90.0, side: ViewSide::Width };
    let cam = Camera::from_view(LOOK_DOWN, 1e5, lens, [100.0, 100.0], [0.0, 0.0, 9.0]).unwrap();
    assert_eq!(cam.target, [0.0, 0.0, 9.0]);
    let img =
        render(&[WorldMesh::new(quad_mesh(9.0, 0.5, 0.0))], &cam, &RenderOptions { width: 100, height: 100, ..RenderOptions::default() }).unwrap();
    assert_ne!(pixel(&img, 50, 50), [255, 255, 255, 255]);
    // A centre of orbit nearer than the model is kept.
    let near = Camera::from_view(LOOK_DOWN, 0.5, lens, [100.0, 100.0], [0.0, 0.0, 9.0]).unwrap();
    assert_eq!(near.target, [0.0, 0.0, 9.5]);
}

#[test]
fn a_saved_scale_so_small_the_view_overflows_is_refused() {
    // 1 / 1e-310 is past f64's range, so no height can be drawn.
    let lens = ViewLens::Orthographic { scale: 1e-310, side: ViewSide::Width };
    let err = Camera::from_view(LOOK_DOWN, 10.0, lens, [1.0, 1.0], [0.0; 3]).unwrap_err();
    assert!(err.to_string().contains("scale"), "{err}");
}

#[test]
fn unusable_saved_views_are_refused() {
    let lens = ViewLens::Perspective { fov: 30.0, side: ViewSide::Min };
    assert!(Camera::from_view([0.0; 12], 1.0, lens, [1.0, 1.0], [0.0; 3]).is_err());
    let along = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0]; // y along z
    assert!(Camera::from_view(along, 1.0, lens, [1.0, 1.0], [0.0; 3]).is_err());
    let nan = [f64::NAN, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0];
    assert!(Camera::from_view(nan, 1.0, lens, [1.0, 1.0], [0.0; 3]).is_err());
}

#[test]
fn drawing_on_several_cores_gives_the_same_picture_as_on_one() {
    // A field of small overlapping triangles at many depths, some see-through, so ties, depth
    // order and blending all matter, cut into runs and bands at awkward places.
    let mut meshes = Vec::new();
    for k in 0..40u32 {
        let (mut positions, mut triangles) = (Vec::new(), Vec::new());
        for i in 0..60u32 {
            let f = f64::from(k * 60 + i);
            let (x, y, z) = ((f * 0.37).sin() * 1.5, (f * 0.53).cos() * 1.5, (f * 0.11).sin());
            let n = u32::try_from(positions.len()).unwrap();
            positions.extend([[x, y, z], [x + 0.6, y + 0.1, z + 0.2], [x + 0.2, y + 0.7, z - 0.1]]);
            triangles.push([n, n + 1, n + 2]);
        }
        let alpha = if k % 5 == 0 { 120 } else { 255 };
        meshes.push(painted(WorldMesh::new(mesh(positions, triangles)), Some([(k * 6) as u8, 200, 90, alpha])));
    }
    let options = RenderOptions { width: 61, height: 47, ..RenderOptions::default() };
    for camera in [
        ortho(5.0),
        Camera { eye: [1.0, -2.0, 6.0], target: [0.0; 3], up: [0.0, 1.0, 0.0], projection: Projection::Perspective { fov_y: 50.0 }, near: None },
    ] {
        let one = render_in(&meshes, &camera, &options, Some(1), MAX_RENDER_WORK).unwrap();
        for workers in [2, 3, 7] {
            assert_eq!(render_in(&meshes, &camera, &options, Some(workers), MAX_RENDER_WORK).unwrap(), one, "{workers} workers");
        }
    }
}

#[test]
fn an_exact_tie_between_layers_keeps_the_earlier_triangle() {
    // The same triangle twice, red then blue: with two workers each is alone in its own layer.
    let triangle = |colour| painted(WorldMesh::new(mesh(vec![[-1.0, -1.0, 0.0], [1.0, -1.0, 0.0], [0.0, 1.0, 0.0]], vec![[0, 1, 2]])), Some(colour));
    let meshes = [triangle([200, 0, 0, 255]), triangle([0, 0, 200, 255])];
    let options = RenderOptions { width: 40, height: 40, ..RenderOptions::default() };
    let one = render_in(&meshes, &ortho(4.0), &options, Some(1), MAX_RENDER_WORK).unwrap();
    assert!(pixel(&one, 20, 20)[0] > pixel(&one, 20, 20)[2], "the first one shows");
    assert_eq!(render_in(&meshes, &ortho(4.0), &options, Some(2), MAX_RENDER_WORK).unwrap(), one);
}

#[test]
fn the_work_limit_is_the_same_on_any_number_of_cores() {
    // Tall triangles, opaque and see-through, that cross every band of rows.
    let tall = |z: f64, alpha| {
        let corners = vec![[-1.5, -1.8, z], [1.5, -1.8, z], [0.0, 1.8, z]];
        painted(WorldMesh::new(mesh(corners, vec![[0, 1, 2]; 9])), Some([90, 120, 200, alpha]))
    };
    let meshes = [tall(0.0, 255), tall(0.5, 120)];
    let options = RenderOptions { width: 40, height: 40, ..RenderOptions::default() };
    let draws = |workers, most| render_in(&meshes, &ortho(4.0), &options, Some(workers), most).is_ok();
    // The least allowance one worker can draw it with.
    let (mut short, mut enough) = (0, MAX_RENDER_WORK);
    while enough - short > 1 {
        let middle = short + (enough - short) / 2;
        if draws(1, middle) { enough = middle } else { short = middle }
    }
    assert!(short > 0);
    for workers in [2, 3, 7] {
        assert!(draws(workers, enough), "{workers} workers draw it with what one needs");
        assert!(!draws(workers, short), "{workers} workers are refused what one is");
    }
}

#[test]
fn a_pixel_with_no_usable_depth_is_the_same_on_any_number_of_cores() {
    // The red triangle's view depth overflows, so along one line its depth key is NaN. The first
    // triangle has no area and draws nothing; it only puts the red one in the second run.
    let (a, b, c) = ([-1.6e308, 0.0, -1.2e308], [-1.2e308, 0.0, -1.6e308], [-1.4e308, -2e307, -1.4e308]);
    let one_of = |corners| WorldMesh::new(mesh(corners, vec![[0, 1, 2]]));
    let meshes = [one_of(vec![a; 3]), painted(one_of(vec![a, b, c]), Some([200, 0, 0, 255]))];
    let camera =
        Camera { eye: [0.0; 3], target: [1.0, 0.0, 1.0], up: [0.0, 1.0, 0.0], projection: Projection::Orthographic { height: 1e308 }, near: None };
    let options = RenderOptions { width: 64, height: 63, lighting: Lighting::Unlit, ..RenderOptions::default() };
    let one = render_in(&meshes, &camera, &options, Some(1), MAX_RENDER_WORK).unwrap();
    assert!(one.rgba.chunks(4).any(|px| px == [200, 0, 0, 255]), "some of it shows");
    assert_eq!(render_in(&meshes, &camera, &options, Some(2), MAX_RENDER_WORK).unwrap(), one);
}
