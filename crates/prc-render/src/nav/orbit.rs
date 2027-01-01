//! Orbiting: a turn about an up axis, a zoom and a pan, each relative to the view that fits the
//! model or, once [`Orbit::anchor_at`] picks a model point, relative to that point.
//!
//! The fitted view frames the sphere round the model's centre that holds every vertex
//! ([`reach`]), so turning the model or reshaping the picture never changes its size.

use std::f64::consts::{FRAC_PI_2, TAU};

use super::axes::{Axis, Upright};
use crate::WorldMesh;
use crate::raster::near;
use crate::render::{Bounds, Camera, Projection, RenderError, vertices};
use crate::vec3::{Vec3, add, cross, dot, length, normalize, scale, sub};

/// How far the view may look up or down, radians: kept off ±90° so it never looks along the up axis.
pub const PITCH_LIMIT: f64 = FRAC_PI_2 - 0.01;
/// The zoom range, as a multiple of the fitted view.
pub const ZOOM_RANGE: (f64, f64) = (0.05, 50.0);
/// How far the pan may move the target, in model radii.
const PAN_LIMIT: f64 = 1e3;
/// The perspective field of view, degrees, vertically.
const FOV_Y: f64 = 30.0;
/// How far apart two unit vectors may be and still show the same view: files round their matrices.
const SAME: f64 = 1e-4;
/// The clear space round the fitted sphere, as a multiple of its radius.
const MARGIN: f64 = 1.05;

/// A named view, turned about an [`Upright`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NamedView {
    /// From the front, right and above, as an isometric drawing looks.
    Isometric,
    /// Along the Front direction.
    Front,
    /// From the right, a quarter turn from Front.
    Right,
    /// Looking down the up axis, just short of it.
    Top,
    /// Against the Front direction.
    Back,
}

impl NamedView {
    /// Every named view, in [`NamedView::token`] order.
    pub const ALL: [NamedView; 5] = [NamedView::Isometric, NamedView::Front, NamedView::Right, NamedView::Top, NamedView::Back];

    /// Its token: `iso`, `front`, `right`, `top` or `back`.
    #[must_use]
    pub fn token(self) -> &'static str {
        match self {
            NamedView::Isometric => "iso",
            NamedView::Front => "front",
            NamedView::Right => "right",
            NamedView::Top => "top",
            NamedView::Back => "back",
        }
    }

    /// The view whose [`NamedView::token`] is `token`.
    #[must_use]
    pub fn from_token(token: &str) -> Option<NamedView> {
        NamedView::ALL.into_iter().find(|v| v.token() == token)
    }

    /// (yaw, pitch) in degrees: yaw 0 looks along Front, positive pitch looks down.
    fn angles(self) -> (f64, f64) {
        match self {
            NamedView::Isometric => (45.0, 35.264),
            NamedView::Front => (0.0, 0.0),
            NamedView::Right => (90.0, 0.0),
            NamedView::Top => (0.0, 89.0),
            NamedView::Back => (180.0, 0.0),
        }
    }
}

/// How far from parallel two unit vectors must be to give a direction across them.
const PARALLEL: f64 = 1e-9;

/// The model point an orbit turns about: its depth along the look, and its offset right and up
/// from the look's axis in model units. An orthographic view shows the height a perspective one
/// would at that depth, so switching projection keeps the scale.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Anchor {
    point: Vec3,
    distance: f64,
    offset: [f64; 2],
    /// Where the view anchored starts to show the model ([`Camera::near`]), which the point picked doesn't change.
    near: Option<f64>,
}

impl Anchor {
    /// The point on the look's axis level with the anchor, for picture axes `right` and `up`.
    fn base(&self, right: Vec3, up: Vec3) -> Vec3 {
        let [x, y] = self.offset;
        sub(sub(self.point, scale(right, x)), scale(up, y))
    }
}

/// Yaw 0, pitch 0 looks along `front`, and `up` appears upward; both unit and perpendicular.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Axes {
    front: Vec3,
    up: Vec3,
}

impl Axes {
    /// The unit direction `yaw` round and `pitch` down from `front`.
    fn look(&self, yaw: f64, pitch: f64) -> Vec3 {
        let (sy, cy) = yaw.sin_cos();
        let (sp, cp) = pitch.sin_cos();
        let right = cross(self.front, self.up);
        add(add(scale(right, -sy * cp), scale(self.front, cy * cp)), scale(self.up, -sp))
    }

    /// The yaw and pitch [`Axes::look`] turns into `direction`, the pitch held inside
    /// [`PITCH_LIMIT`]; `None` for a zero or non-finite direction.
    fn angles(&self, direction: Vec3) -> Option<(f64, f64)> {
        let d = normalize(direction)?;
        let pitch = (-dot(d, self.up)).clamp(-1.0, 1.0).asin();
        let yaw = (-dot(d, cross(self.front, self.up))).atan2(dot(d, self.front));
        Some((yaw, pitch.clamp(-PITCH_LIMIT, PITCH_LIMIT)))
    }

    /// The picture's right and up when looking along `dir`; `None` when `dir` lies along up.
    fn picture(&self, dir: Vec3) -> Option<(Vec3, Vec3)> {
        let right = normalize(cross(dir, self.up))?;
        Some((right, cross(right, dir)))
    }
}

/// Where the camera is, relative to the fitted view or to the point turned about.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Orbit {
    yaw: f64,
    pitch: f64,
    zoom: f64,
    pan: [f64; 2],
    perspective: bool,
    /// The perspective field of view, degrees, vertically.
    fov_y: f64,
    axes: Axes,
    anchor: Option<Anchor>,
}

impl Orbit {
    /// `view`, turned about `upright`.
    #[must_use]
    pub fn named(view: NamedView, perspective: bool, upright: Upright) -> Orbit {
        let (yaw, pitch) = view.angles();
        let axes = Axes { front: upright.front().vector(), up: upright.up().vector() };
        Orbit { yaw: yaw.to_radians(), pitch: pitch.to_radians(), zoom: 1.0, pan: [0.0; 2], perspective, fov_y: FOV_Y, axes, anchor: None }
    }

    /// Looking along `direction`, turning about `up` with the part along `direction` removed; `None`
    /// when either is zero or not finite, or they are parallel.
    #[must_use]
    pub fn looking(direction: [f64; 3], up: [f64; 3], perspective: bool) -> Option<Orbit> {
        let front = normalize(direction)?;
        let up = normalize(up)?;
        // Parallel unit vectors leave a rounding residue, not a direction.
        let across = sub(up, scale(front, dot(up, front)));
        if length(across) < PARALLEL {
            return None;
        }
        let up = normalize(across)?;
        Some(Orbit { yaw: 0.0, pitch: 0.0, zoom: 1.0, pan: [0.0; 2], perspective, fov_y: FOV_Y, axes: Axes { front, up }, anchor: None })
    }

    /// The view `camera` shows, turned about the point `about` (the camera's own target when `about` is not
    /// ahead of it). It turns about the model axis nearest the picture's up, as a turntable does, or, for a
    /// view that axis cannot show (a tilted one, say), about the picture's up. `None` when the camera forms no view.
    #[must_use]
    pub fn from_camera(camera: &Camera, about: [f64; 3]) -> Option<Orbit> {
        let [_, image_up, forward] = camera.basis().ok()?;
        let nearest = Axis::ALL.into_iter().max_by(|a, b| dot(a.vector(), image_up).total_cmp(&dot(b.vector(), image_up)))?;
        let (perspective, fov_y) = match camera.projection {
            Projection::Perspective { fov_y } => (true, fov_y),
            Projection::Orthographic { .. } => (false, FOV_Y),
        };
        let mut upright = Orbit::named(NamedView::Front, perspective, Upright::default().with_up(nearest));
        upright.look_along(forward);
        let dir = upright.direction();
        let same = |a: Vec3, b: Vec3| length(sub(a, b)) < SAME;
        let shows = same(dir, forward) && upright.axes.picture(dir).is_some_and(|(_, up)| same(up, image_up));
        let mut orbit = if shows { upright } else { Orbit::looking(forward, image_up, perspective)? };
        orbit.fov_y = fov_y;
        (orbit.anchor_at(camera, about) || orbit.anchor_at(camera, camera.target)).then_some(orbit)
    }

    /// Radians round the up axis, in `[0, 2π)` once turned.
    #[must_use]
    pub fn yaw(&self) -> f64 {
        self.yaw
    }

    /// Radians above the horizon, looking down when positive; within [`PITCH_LIMIT`].
    #[must_use]
    pub fn pitch(&self) -> f64 {
        self.pitch
    }

    /// The zoom, as a multiple of the fitted view; within [`ZOOM_RANGE`].
    #[must_use]
    pub fn zoom(&self) -> f64 {
        self.zoom
    }

    /// The target's shift along the picture's right and up, in model radii.
    #[must_use]
    pub fn pan(&self) -> [f64; 2] {
        self.pan
    }

    /// Whether the projection is perspective rather than orthographic.
    #[must_use]
    pub fn perspective(&self) -> bool {
        self.perspective
    }

    /// The point turned about, once [`Orbit::anchor_at`] has picked one.
    #[must_use]
    pub fn anchor(&self) -> Option<[f64; 3]> {
        self.anchor.map(|a| a.point)
    }

    /// Switch projection; an anchored view keeps its scale.
    pub fn set_perspective(&mut self, perspective: bool) {
        self.perspective = perspective;
    }

    /// The unit direction the camera looks along.
    #[must_use]
    pub fn direction(&self) -> [f64; 3] {
        self.axes.look(self.yaw, self.pitch)
    }

    /// Turn by `yaw` round the up axis and `pitch` down, radians; non-finite turns are ignored.
    pub fn turn(&mut self, yaw: f64, pitch: f64) {
        if yaw.is_finite() && pitch.is_finite() {
            self.yaw = (self.yaw + yaw).rem_euclid(TAU);
            self.pitch = (self.pitch + pitch).clamp(-PITCH_LIMIT, PITCH_LIMIT);
        }
    }

    /// Move the target by `[right, up]` model radii; non-finite moves are ignored.
    pub fn pan_by(&mut self, [right, up]: [f64; 2]) {
        if right.is_finite() && up.is_finite() {
            self.set_pan([self.pan[0] + right, self.pan[1] + up]);
        }
    }

    /// Look along `direction`, fitted again; a direction along the up axis stops just short of it,
    /// and a zero or non-finite one changes nothing.
    pub fn look_along(&mut self, direction: [f64; 3]) {
        if let Some((yaw, pitch)) = self.axes.angles(direction) {
            (self.yaw, self.pitch) = (yaw, pitch);
            self.refit();
        }
    }

    /// Back to the view that fits the whole model, keeping the direction: no zoom, pan or anchor.
    pub fn refit(&mut self) {
        (self.zoom, self.pan, self.anchor) = (1.0, [0.0; 2], None);
    }

    /// Turn about `point` from now on without moving the picture; `camera` is this orbit's
    /// camera, and `point` stays where it shows on it. Whether the point was taken: not when it
    /// is not finite, or lies at or behind the eye of a perspective view.
    pub fn anchor_at(&mut self, camera: &Camera, point: [f64; 3]) -> bool {
        let dir = self.direction();
        let Some((right, image_up)) = self.axes.picture(dir) else { return false };
        let v = sub(point, camera.eye);
        let offset = [dot(v, right), dot(v, image_up)];
        let distance = match camera.projection {
            Projection::Orthographic { height } => height / 2.0 / half_fov(self.fov_y).tan(),
            Projection::Perspective { .. } => dot(v, dir),
        };
        let taken = distance.is_finite() && distance > 0.0 && offset.iter().all(|c| c.is_finite());
        if taken {
            let near = matches!(camera.projection, Projection::Perspective { .. }).then(|| near(camera));
            self.anchor = Some(Anchor { point, distance, offset, near });
            (self.zoom, self.pan) = (1.0, [0.0; 2]);
        }
        taken
    }

    /// Pan so `point` sits at the picture's centre, keeping the turn and the zoom.
    pub fn centre_on(&mut self, bounds: &Bounds, point: [f64; 3]) {
        let Some((right, image_up)) = self.axes.picture(self.direction()) else { return };
        let centre = self.anchor.map_or_else(|| bounds.centre(), |a| a.base(right, image_up));
        let off = sub(point, centre);
        let r = radius(bounds);
        let pan = [dot(off, right) / r, dot(off, image_up) / r];
        if pan.iter().all(|c| c.is_finite()) {
            self.set_pan(pan);
        }
    }

    /// Multiply the zoom by `factor` (held within [`ZOOM_RANGE`]), keeping the model point under
    /// the pointer where it is on the picture. `offset` is the pointer's position from the
    /// picture's centre, right and up, in picture heights; `bounds`, `reach` and `aspect` are as
    /// [`Orbit::camera`] takes them. Exact on the plane through the target facing the camera, the
    /// plane the pan moves in. A factor that is not positive and finite changes nothing.
    pub fn zoom_at(&mut self, bounds: &Bounds, reach: f64, aspect: f64, factor: f64, offset: [f64; 2]) {
        if !(factor.is_finite() && factor > 0.0 && offset.iter().all(|c| c.is_finite())) {
            return;
        }
        let before = self.zoom;
        let after = (before * factor).clamp(ZOOM_RANGE.0, ZOOM_RANGE.1);
        let fitted = Orbit { zoom: 1.0, pan: [0.0; 2], ..*self };
        // What one picture height spans at zoom 1, in model radii.
        let span = fitted.camera(bounds, reach, aspect).map_or(2.0, |c| visible_height(&c)) / radius(bounds);
        let shift = span * (1.0 / before - 1.0 / after);
        let [x, y] = offset;
        self.set_pan([self.pan[0] + x * shift, self.pan[1] + y * shift]);
        self.zoom = after;
    }

    /// The camera for a model in `bounds` whose every vertex lies within `reach` of its centre
    /// ([`reach`]; [`Bounds::radius`] stands in when it is not positive), for a picture of `aspect`
    /// (width / height; 1 stands in when it is not positive).
    ///
    /// # Errors
    /// [`RenderError::Camera`] when the view does not form: a reach or a position out of the
    /// finite range.
    pub fn camera(&self, bounds: &Bounds, reach: f64, aspect: f64) -> Result<Camera, RenderError> {
        let dir = self.direction();
        let (right, image_up) = self.axes.picture(dir).ok_or(RenderError::Camera("the view looks along its up axis"))?;
        let up = self.axes.up;
        let mut camera = match self.anchor {
            Some(a) => about(a, dir, (right, image_up), up, self.lens()),
            None => {
                let reach = match reach {
                    r if !r.is_finite() => return Err(RenderError::Camera("the model's reach is out of range")),
                    r if r > 0.0 => r,
                    _ => radius(bounds),
                };
                fitted(bounds.centre(), reach, dir, up, self.lens(), aspect)
            }
        };
        let [x, y] = self.pan;
        let target = add(camera.target, scale(add(scale(right, x), scale(image_up, y)), radius(bounds)));
        camera.eye = add(target, scale(sub(camera.eye, camera.target), 1.0 / self.zoom));
        camera.target = target;
        camera.near = camera.near.map(|near| near / self.zoom);
        if let Projection::Orthographic { height } = camera.projection {
            camera.projection = Projection::Orthographic { height: height / self.zoom };
        }
        let finite = camera.eye.iter().chain(&camera.target).all(|c| c.is_finite())
            && match camera.projection {
                Projection::Orthographic { height } => height.is_finite() && height > 0.0,
                Projection::Perspective { .. } => true,
            };
        if !finite {
            return Err(RenderError::Camera("the view is out of range"));
        }
        camera.basis()?;
        Ok(camera)
    }

    /// Move the picture by `[right, down]` picture heights, so the model follows a pointer that moved so far.
    /// `bounds`, `reach` and `aspect` are as [`Orbit::camera`] takes them; non-finite moves are ignored.
    pub fn drag_by(&mut self, bounds: &Bounds, reach: f64, aspect: f64, [right, down]: [f64; 2]) {
        let Ok(camera) = self.camera(bounds, reach, aspect) else { return };
        let span = visible_height(&camera) / radius(bounds);
        self.pan_by([-right * span, down * span]);
    }

    /// Whether the projection is perspective, and its field of view.
    fn lens(&self) -> (bool, f64) {
        (self.perspective, self.fov_y)
    }

    /// The pan, each part held within [`PAN_LIMIT`]; a non-finite pan changes nothing.
    fn set_pan(&mut self, pan: [f64; 2]) {
        if pan.iter().all(|c| c.is_finite()) {
            self.pan = pan.map(|c| c.clamp(-PAN_LIMIT, PAN_LIMIT));
        }
    }
}

/// How far the farthest vertex the meshes draw lies from `bounds`' centre: the radius of the
/// sphere [`Orbit::camera`] fits. Half the box's diagonal when there is none, and infinite when a
/// distance overflows, which [`Orbit::camera`] refuses.
#[must_use]
pub fn reach(meshes: &[WorldMesh], bounds: &Bounds) -> f64 {
    let c = bounds.centre();
    let far = vertices(meshes).map(|p| length(sub(p, c))).fold(0.0_f64, |far, d| if d.is_finite() { far.max(d) } else { f64::INFINITY });
    if far > 0.0 { far } else { radius(bounds) }
}

/// Half the vertical field of view `fov_y` (degrees), radians.
fn half_fov(fov_y: f64) -> f64 {
    (fov_y / 2.0).to_radians()
}

/// The camera looking along `dir` that holds the sphere of `reach` round `centre` in a picture of
/// `aspect`, whichever way it looks; only the picture's shorter side changes the model's size.
fn fitted(centre: Vec3, reach: f64, dir: Vec3, up: Vec3, (perspective, fov_y): (bool, f64), aspect: f64) -> Camera {
    let r = reach * MARGIN;
    let aspect = if aspect.is_finite() && aspect > 0.0 { aspect } else { 1.0 };
    let half = half_fov(fov_y).min((half_fov(fov_y).tan() * aspect).atan());
    let (distance, projection) = if perspective {
        (r / half.sin(), Projection::Perspective { fov_y })
    } else {
        (2.0 * r, Projection::Orthographic { height: 2.0 * r / aspect.min(1.0) })
    };
    Camera { eye: sub(centre, scale(dir, distance)), target: centre, up, projection, near: None }
}

/// The camera looking along `dir` that shows `anchor`'s point at its depth and offset.
fn about(anchor: Anchor, dir: Vec3, (right, image_up): (Vec3, Vec3), up: Vec3, (perspective, fov_y): (bool, f64)) -> Camera {
    let base = anchor.base(right, image_up);
    let projection = if perspective {
        Projection::Perspective { fov_y }
    } else {
        Projection::Orthographic { height: 2.0 * anchor.distance * half_fov(fov_y).tan() }
    };
    Camera { eye: sub(base, scale(dir, anchor.distance)), target: base, up, projection, near: anchor.near }
}

/// The model's radius, or 1 for a model with no extent.
fn radius(bounds: &Bounds) -> f64 {
    match bounds.radius() {
        r if r.is_finite() && r > 0.0 => r,
        _ => 1.0,
    }
}

/// How much of the target plane the picture shows vertically, in model units.
fn visible_height(camera: &Camera) -> f64 {
    match camera.projection {
        Projection::Orthographic { height } => height,
        Projection::Perspective { fov_y } => 2.0 * length(sub(camera.eye, camera.target)) * half_fov(fov_y).tan(),
    }
}

#[cfg(test)]
#[path = "orbit_tests.rs"]
mod tests;
