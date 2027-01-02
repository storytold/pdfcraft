//! The 3D models shown on the pages (PDF 3D annotations, ISO 32000-2 §13.6): each is read and drawn by background
//! jobs into its annotation's box, and turned, moved and zoomed there with the Select tool or the keyboard.
//!
//! A model shows when its file says to (`/3DA`), or once the reader clicks it; until then the page keeps its poster.
//! Those that show themselves do so one after another and only while there is room ([`MAX_SCENE_BYTES`]), and the
//! pictures in view share [`MAX_PICTURE_PIXELS`], so a file of a thousand models can't fill the memory.
//! The page parts ([`parts`]) take the presses, the wheel and the keys; [`ModelViews`] moves the camera
//! ([`Orbit`]) by them and asks for the picture; the page overlays paint it.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::sync::Arc;

use craft::behavior::{CursorIcon, HitShape, MoveMods, NavMove, PressPhase};
use craft::host::queue::{JobQueue, Priority, QueueOptions};
use craft::host::{Jobs, Wake};
use egui::{ColorImage, Pos2, TextureHandle, TextureId, TextureOptions, Vec2};
use pdfcraft_engine::model3d::Model3dKind;
use pdfcraft_prc_render::nav::{NamedView, Orbit, Upright, reach};
use pdfcraft_prc_render::{Bounds, Camera, RenderOptions, ViewLens, ViewSide, WorldMesh, assemble, render};
use pdfcraft_render::{Annot3d, Dimension3d, DocInfo, Format3d, Projection3d};

use crate::canvas::PageXform;
use crate::canvas::page_parts::{Owner, PageLayer, PagePart, PagePress};

/// The longest side a picture is drawn at, in pixels, at rest and while the model moves.
const MAX_SIDE: f32 = 2048.0;
const MAX_MOVING_SIDE: f32 = 800.0;
/// How long after its last move a model is drawn sharp again, in seconds.
const SETTLE: f64 = 0.25;
/// How many models out of view are kept, so scrolling back to one shows it as it was left.
const KEPT_OUT_OF_VIEW: usize = 4;
/// How much the models in view may hold, in bytes of their meshes, for another one to show itself: past it they wait
/// for a click. Also how much is held with those out of view, but for the last one seen.
const MAX_SCENE_BYTES: usize = 512 << 20;
/// How many pixels the pictures in view have together, at 4 bytes each: past it all of them are drawn coarser.
const MAX_PICTURE_PIXELS: f32 = (64 << 20) as f32;
/// What one press of an arrow turns, in radians, and moves, in picture heights; and what `+` magnifies.
const TURN_STEP: f64 = std::f64::consts::PI / 12.0;
const MOVE_STEP: f64 = 0.1;
const ZOOM_STEP: f64 = 1.25;
/// The zoom exponent of one point of wheel scroll.
const WHEEL_ZOOM: f64 = 0.004;

/// A page and the model's position in its `/Annots`.
type ModelKey = (usize, usize);

/// A model to read, and the document's edit generation, since an edit can renumber the models.
type ReadKey = (ModelKey, Option<u64>);

/// What a key does to the focused model.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum ModelStep {
    /// An arrow: turns the model, or moves it with Shift.
    Arrow(NavMove, MoveMods),
    /// `+`: closer.
    ZoomIn,
    /// `-`: farther.
    ZoomOut,
    /// Home: the view it opened on.
    Reset,
}

/// Every model a document view has shown.
#[derive(Default)]
pub(crate) struct ModelViews {
    models: HashMap<ModelKey, Model>,
    /// Reads models, one at a time.
    reads: Option<JobQueue<ReadKey, Result<Read, Unreadable>>>,
    /// Draws pictures, one at a time; keyed by [`Model::id`], so none is taken for a model read since.
    draws: Option<JobQueue<u64, Drawn>>,
    /// The edit generation the models were read, or last checked, at, and the annotations listed then.
    generation: Option<u64>,
    listed: Vec<Annot3d>,
    /// The next [`Model::id`].
    next_id: u64,
    /// The model that has the key focus, which the wheel zooms.
    focused: Option<ModelKey>,
}

/// A picture drawn, or why it couldn't be, and what it was asked to show.
type Drawn = (Look, Result<ColorImage, String>);

/// What a read of a model's stream found.
enum Read {
    /// The model already shown.
    Same,
    New(Arc<Scene>),
}

/// Why a model can't be read. A job has no interface language, so the words are chosen when its answer is taken.
enum Unreadable {
    NotPrc,
    Empty,
    /// The reader's own reason.
    Because(String),
}

impl Unreadable {
    fn text(self) -> String {
        match self {
            Unreadable::NotPrc => tl!("only PRC models can be shown").to_owned(),
            Unreadable::Empty => tl!("the model is empty").to_owned(),
            Unreadable::Because(why) => why,
        }
    }
}

/// A model read and placed.
struct Scene {
    meshes: Vec<WorldMesh>,
    bounds: Bounds,
    reach: f64,
    /// The hash of the stream it was read from.
    hash: u64,
    /// What its meshes hold.
    bytes: usize,
}

struct Model {
    /// Its own, and another once it is read anew.
    id: u64,
    state: State,
    /// Whether a job to read it, or to check that it is still this model, has been asked for at this generation.
    asked_read: bool,
    texture: Option<TextureHandle>,
    /// What the texture shows, and what the last draw asked for shows.
    drawn: Option<Look>,
    asked: Option<Look>,
    /// Where the pointer was in the last pass of a drag.
    grabbed: Option<Pos2>,
    /// Until when the model counts as moving.
    moving_until: f64,
    /// When it was last in view.
    seen: f64,
}

enum State {
    Loading,
    Ready(Box<View>),
    Failed(String),
}

struct View {
    scene: Arc<Scene>,
    orbit: Orbit,
    /// The view it opened on.
    home: Orbit,
}

/// What a picture shows.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Look {
    camera: Camera,
    size: [u32; 2],
    background: [u8; 4],
}

/// What the page shows in a model's box.
pub(crate) enum Shown<'a> {
    /// Nothing yet: the page's own picture of it, its poster.
    Poster,
    Loading,
    Failed(&'a str),
    Picture(TextureId),
}

impl Shown<'_> {
    /// What the box says while it shows no picture: how to show the model, or why it can't be. Empty for a picture.
    pub(crate) fn notice(&self, format: Format3d) -> String {
        match (self, format) {
            (Shown::Picture(_), _) => String::new(),
            (Shown::Loading, _) => tl!("Loading…").to_owned(),
            (Shown::Failed(why), _) => crate::i18n::fmt(tl!("Can't show this model: {why}"), &[("why", why)]),
            (Shown::Poster, Format3d::Prc) => tl!("Click with the Select tool to show it").to_owned(),
            (Shown::Poster, Format3d::U3d) => tl!("PdfCraft can't show U3D models yet").to_owned(),
            (Shown::Poster, Format3d::Unknown) => tl!("PdfCraft can't show this model's format").to_owned(),
        }
    }
}

/// What a model of `format` is called.
pub(crate) fn title(format: Format3d) -> &'static str {
    match format {
        Format3d::Prc => tl!("3D model (PRC)"),
        Format3d::U3d => tl!("3D model (U3D)"),
        Format3d::Unknown => tl!("3D model"),
    }
}

/// Where a model's box is on screen: its corners as it is drawn upright, clockwise from its top left.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Frame {
    pub(crate) corners: [Pos2; 4],
    /// Width over height.
    aspect: f64,
}

impl Frame {
    /// The box of `model` on its page, `None` when it has no area or the page can't place it.
    pub(crate) fn of(model: &Annot3d, info: &DocInfo, xf: &PageXform) -> Option<Frame> {
        let page = info.pages.get(model.page)?;
        let rect = model.rect.map(f64::from);
        let [x0, y0, x1, y1] = rect;
        let corners = xf.user_image_corners(page, rect, 0);
        let aspect = (x1 - x0) / (y1 - y0);
        let frame = Frame { corners, aspect };
        let usable = aspect.is_finite() && aspect > 0.0 && corners.iter().all(|c| c.is_finite()) && frame.size().min_elem() > 0.0;
        usable.then_some(frame)
    }

    /// Its width and height on screen.
    fn size(&self) -> Vec2 {
        let [tl, tr, _, bl] = self.corners;
        Vec2::new((tr - tl).length(), (bl - tl).length())
    }

    /// It with every side moved out by `by` points.
    pub(crate) fn grown(self, by: f32) -> Frame {
        let [tl, tr, br, bl] = self.corners;
        let (right, down) = ((tr - tl).normalized() * by, (bl - tl).normalized() * by);
        Frame { corners: [tl - right - down, tr + right - down, br + right + down, bl - right + down], ..self }
    }

    /// `by`, a move on screen, as picture heights right and down.
    fn moved(&self, by: Vec2) -> [f64; 2] {
        let [tl, tr, _, bl] = self.corners;
        let height = self.size().y;
        [tr - tl, bl - tl].map(|side| f64::from(by.dot(side.normalized()) / height))
    }

    /// The point `at` on screen, from the picture's centre, as picture heights right and up.
    fn offset(&self, at: Pos2) -> [f64; 2] {
        let [tl, _, br, _] = self.corners;
        let [right, down] = self.moved(at - tl.lerp(br, 0.5));
        [right, -down]
    }
}

impl ModelViews {
    /// What the page shows for the model `key`.
    pub(crate) fn shown(&self, key: ModelKey) -> Shown<'_> {
        let Some(model) = self.models.get(&key) else { return Shown::Poster };
        match (&model.state, &model.texture) {
            (State::Failed(why), _) => Shown::Failed(why),
            (State::Ready(_), Some(texture)) => Shown::Picture(texture.id()),
            _ => Shown::Loading,
        }
    }

    /// Whether the model `key` has the key focus.
    pub(crate) fn is_focused(&self, key: ModelKey) -> bool {
        self.focused == Some(key)
    }

    /// Notes the page part that has the key focus.
    pub(crate) fn note_focus(&mut self, part: Option<(Owner, usize)>) {
        self.focused = match part {
            Some((Owner::Model3d { index }, page)) => Some((page, index)),
            _ => None,
        };
    }

    /// Shows the model `key`; one that failed is read again.
    pub(crate) fn activate(&mut self, key: ModelKey) {
        if self.models.get(&key).is_none_or(|m| matches!(m.state, State::Failed(_))) {
            let model = Model::new(take_id(&mut self.next_id));
            self.models.insert(key, model);
        }
    }

    /// Reads a press on the model `press` names: a click shows it, and once it shows a drag turns it, or moves it with
    /// Shift or the middle button, and a double click goes back to the view it opened on.
    pub(crate) fn press(&mut self, press: &PagePress, frame: &Frame, now: f64) {
        let Owner::Model3d { index } = press.owner else { return };
        let key = (press.page, index);
        if let PressPhase::Release { start, click: true, .. } = press.phase {
            if start.button != craft::behavior::PointerButton::Primary {
                return;
            }
            match self.models.get_mut(&key).map(|m| (&mut m.state, &mut m.moving_until)) {
                Some((State::Ready(view), moving_until)) if start.clicks == 2 => {
                    view.orbit = view.home;
                    *moving_until = now;
                }
                Some((State::Ready(_), _)) => {}
                _ => self.activate(key),
            }
        }
        let Some(model) = self.models.get_mut(&key) else { return };
        let (start, pos) = match press.phase {
            PressPhase::DragStart { start, pos, .. } | PressPhase::Drag { start, pos, .. } => (start, pos),
            _ => {
                if !matches!(press.phase, PressPhase::Held { .. }) {
                    model.grabbed = None;
                }
                return;
            }
        };
        // By where the pointer is, so a pass that reads the same phase twice moves the model once. A drag let go of
        // (`let_go`) and then read again goes on from where the pointer is.
        let from = if matches!(press.phase, PressPhase::DragStart { .. }) { start.origin } else { pos };
        let last = model.grabbed.replace(pos).unwrap_or(from);
        let State::Ready(view) = &mut model.state else { return };
        if pos == last {
            return;
        }
        let by = frame.moved(pos - last);
        if press.mods.shift || start.button == craft::behavior::PointerButton::Middle {
            view.shift(by, frame);
        } else {
            view.turn(by.map(|v| v * std::f64::consts::PI));
        }
        model.moving_until = now + SETTLE;
    }

    /// Ends any drag: its release will not come.
    pub(crate) fn let_go(&mut self) {
        for model in self.models.values_mut() {
            model.grabbed = None;
        }
    }

    /// Zooms the model `key` by `scroll` points of wheel about the screen point `at`.
    pub(crate) fn wheel(&mut self, key: ModelKey, scroll: f32, at: Option<Pos2>, frame: &Frame, now: f64) {
        let offset = at.map_or([0.0; 2], |at| frame.offset(at));
        self.change(key, now, |view| view.zoom((f64::from(scroll) * WHEEL_ZOOM).exp(), offset, frame));
    }

    /// Does `step` to the model `key`.
    pub(crate) fn step(&mut self, key: ModelKey, step: ModelStep, frame: &Frame, now: f64) {
        self.change(key, now, |view| match step {
            ModelStep::Arrow(mv, mods) => {
                let [right, down] = match mv {
                    NavMove::Back => [-1.0, 0.0],
                    NavMove::Forward => [1.0, 0.0],
                    NavMove::Up => [0.0, -1.0],
                    NavMove::Down => [0.0, 1.0],
                    _ => return,
                };
                if mods.extend {
                    view.shift([right * MOVE_STEP, down * MOVE_STEP], frame);
                } else {
                    view.turn([right * TURN_STEP, down * TURN_STEP]);
                }
            }
            ModelStep::ZoomIn => view.zoom(ZOOM_STEP, [0.0; 2], frame),
            ModelStep::ZoomOut => view.zoom(1.0 / ZOOM_STEP, [0.0; 2], frame),
            ModelStep::Reset => view.orbit = view.home,
        });
    }

    fn change(&mut self, key: ModelKey, now: f64, change: impl FnOnce(&mut View)) {
        if let Some(model) = self.models.get_mut(&key)
            && let State::Ready(view) = &mut model.state
        {
            change(view);
            model.moving_until = now + SETTLE;
        }
    }

    /// Shows the models in view that show themselves, takes the finished jobs and asks for the ones still needed.
    /// `in_view` is each model whose box shows, with that box.
    pub(crate) fn refresh(
        &mut self,
        ctx: &egui::Context,
        doc: &pdfcraft_engine::Document,
        in_view: &[(&Annot3d, Frame)],
        jobs: &Arc<dyn Jobs>,
        wake: &Wake,
    ) {
        let now = ctx.input(|i| i.time);
        self.check_edits(doc);
        for (annot, _) in in_view {
            if let Some(model) = self.models.get_mut(&(annot.page, annot.index)) {
                model.seen = now;
            }
        }
        self.take_reads(&doc.info.annots_3d);
        self.show_next(in_view, now);
        self.ask_reads(doc, jobs, wake);
        self.take_draws(ctx);
        let scale = ctx.pixels_per_point();
        let ready = |annot: &Annot3d| matches!(self.models.get(&(annot.page, annot.index)), Some(Model { state: State::Ready(_), .. }));
        let most = MAX_SIDE * share(in_view.iter().filter(|(annot, _)| ready(annot)).map(|(_, frame)| frame.size() * scale));
        for (annot, frame) in in_view {
            let Some(model) = self.models.get_mut(&(annot.page, annot.index)) else { continue };
            let State::Ready(view) = &model.state else { continue };
            let moving = now < model.moving_until || model.grabbed.is_some();
            if now < model.moving_until {
                ctx.request_repaint_after(std::time::Duration::from_secs_f64(model.moving_until - now));
            }
            let look = match view.look(annot, frame, scale, most, moving) {
                Ok(look) => look,
                Err(why) => {
                    model.state = State::Failed(why);
                    continue;
                }
            };
            if model.asked == Some(look) {
                continue;
            }
            model.asked = Some(look);
            let scene = Arc::clone(&view.scene);
            let queue = self.draws.get_or_insert_with(|| JobQueue::new(Arc::clone(jobs), wake.clone(), options("draw-3d-model")));
            queue.submit(model.id, Priority::VISIBLE, move |_| (look, scene.draw(&look)));
        }
        // A job that ran at once (the web, or a host that runs them inline) shows in this pass.
        self.take_draws(ctx);
        self.forget_old(now);
        if let Some(queue) = &self.draws {
            queue.reprioritize(|id, priority| self.models.values().any(|m| m.id == *id).then_some(priority));
        }
    }

    /// Starts on the next model in view that shows itself: one at a time, and only while those in view leave room.
    fn show_next(&mut self, in_view: &[(&Annot3d, Frame)], now: f64) {
        let mut held = 0;
        for model in self.models.values().filter(|m| m.seen == now) {
            if matches!(model.state, State::Loading) {
                return;
            }
            held += model.bytes();
        }
        if held >= MAX_SCENE_BYTES {
            return;
        }
        let waiting = in_view.iter().filter(|(annot, _)| annot.format == Format3d::Prc && annot.activates_itself);
        if let Some(key) = waiting.map(|(annot, _)| (annot.page, annot.index)).find(|key| !self.models.contains_key(key)) {
            let model = Model { seen: now, ..Model::new(take_id(&mut self.next_id)) };
            self.models.insert(key, model);
        }
    }

    /// After an edit, each model goes with its annotation to where that now is, and is dropped when the document no
    /// longer lists it. Those left are read again to tell whether each is still the same model. They show meanwhile.
    fn check_edits(&mut self, doc: &pdfcraft_engine::Document) {
        let generation = doc.edit_generation();
        if self.generation == Some(generation) {
            return;
        }
        self.generation = Some(generation);
        let before = std::mem::replace(&mut self.listed, doc.info.annots_3d.clone());
        for (key, mut model) in std::mem::take(&mut self.models) {
            let was = before.iter().find(|a| (a.page, a.index) == key);
            let same = self.listed.iter().filter(|a| a.format == Format3d::Prc && was.is_none_or(|was| same_annotation(was, a)));
            // An annotation can be listed twice: its place now is the one it had, if that is still it.
            let now = same.map(|a| (a.page, a.index)).min_by_key(|now| *now != key);
            // One asked for before the first look at the list has only its place to go by.
            if let Some(now) = now.filter(|now| was.is_some() || *now == key) {
                model.asked_read = false;
                self.models.insert(now, model);
            }
        }
        if let Some(queue) = &self.reads {
            queue.reprioritize(|(_, at), priority| (*at == Some(generation)).then_some(priority));
        }
    }

    fn ask_reads(&mut self, doc: &pdfcraft_engine::Document, jobs: &Arc<dyn Jobs>, wake: &Wake) {
        for (key, model) in self.models.iter_mut().filter(|(_, m)| !m.asked_read) {
            model.asked_read = true;
            let Some(read) = doc.model_3d_job(key.0, key.1) else {
                model.state = State::Failed(tl!("the document can't be read").to_owned());
                continue;
            };
            let known = model.scene().map(|scene| scene.hash);
            let queue = self.reads.get_or_insert_with(|| JobQueue::new(Arc::clone(jobs), wake.clone(), options("read-3d-model")));
            queue.submit((*key, self.generation), Priority::VISIBLE, move |_| Scene::read(read, known));
        }
    }

    fn take_reads(&mut self, listed: &[Annot3d]) {
        let Some(queue) = &self.reads else { return };
        #[cfg(target_arch = "wasm32")]
        queue.run_inline(1);
        while let Some(done) = queue.try_recv() {
            let (key, generation) = done.key;
            let annot = listed.iter().find(|a| (a.page, a.index) == key);
            let (Some(model), Some(annot), true) = (self.models.get_mut(&key), annot, generation == self.generation) else { continue };
            let state = match done.result {
                Ok(Read::Same) => continue,
                Ok(Read::New(scene)) => View::opening(scene, annot).map_or_else(State::Failed, |view| State::Ready(Box::new(view))),
                Err(why) => State::Failed(why.text()),
            };
            *model = Model { state, asked_read: true, seen: model.seen, ..Model::new(take_id(&mut self.next_id)) };
        }
    }

    fn take_draws(&mut self, ctx: &egui::Context) {
        let Some(queue) = &self.draws else { return };
        #[cfg(target_arch = "wasm32")]
        queue.run_inline(1);
        while let Some(done) = queue.try_recv() {
            let (look, picture) = done.result;
            // One asked for a model since read anew, or no longer shown, is no one's.
            let Some(model) = self.models.values_mut().find(|m| m.id == done.key) else { continue };
            match picture {
                Ok(image) => {
                    match &mut model.texture {
                        Some(texture) => texture.set(image, TextureOptions::LINEAR),
                        None => model.texture = Some(ctx.load_texture("3d-model", image, TextureOptions::LINEAR)),
                    }
                    model.drawn = Some(look);
                }
                Err(why) if model.asked == Some(look) => model.state = State::Failed(why),
                Err(_) => {}
            }
        }
    }

    /// Lets go of the models longest out of view, past the few kept and the room there is. The last one seen stays
    /// whatever it holds.
    fn forget_old(&mut self, now: f64) {
        let mut away: Vec<_> = self.models.iter().filter(|(_, m)| m.seen < now).map(|(key, m)| (*key, m.seen)).collect();
        away.sort_by(|a, b| b.1.total_cmp(&a.1));
        let mut held: usize = self.models.values().filter(|m| m.seen >= now).map(Model::bytes).sum();
        for (nth, (key, _)) in away.into_iter().enumerate() {
            held += self.models.get(&key).map_or(0, Model::bytes);
            if nth >= KEPT_OUT_OF_VIEW || nth > 0 && held > MAX_SCENE_BYTES {
                self.models.remove(&key);
            }
        }
    }

    /// The camera the model `key` is seen through, and whether its picture shows it at rest.
    #[cfg(test)]
    pub(crate) fn camera(&self, key: ModelKey) -> Option<(Camera, bool)> {
        let model = self.models.get(&key)?;
        let look = model.asked?;
        Some((look.camera, model.drawn == model.asked))
    }
}

/// What share of [`MAX_SIDE`] the pictures of boxes of `sizes`, in pixels, may have for all of them to keep to
/// [`MAX_PICTURE_PIXELS`]. It goes by halves, so that one more model seldom has the others drawn again.
fn share(sizes: impl Iterator<Item = Vec2>) -> f32 {
    let sizes: Vec<Vec2> = sizes.collect();
    let pixels =
        |most: f32| -> f32 { sizes.iter().map(|size| (*size * (most / size.max_elem()).min(1.0)).max(Vec2::splat(1.0))).map(|s| s.x * s.y).sum() };
    let mut share = 1.0;
    while MAX_SIDE * share > 1.0 && pixels(MAX_SIDE * share) > MAX_PICTURE_PIXELS {
        share /= 2.0;
    }
    share
}

fn take_id(next: &mut u64) -> u64 {
    *next += 1;
    *next
}

/// Whether `now`, listed after an edit, is the annotation `was`, listed before it. One that is no object of its own is
/// told by where and how it shows.
fn same_annotation(was: &Annot3d, now: &Annot3d) -> bool {
    match (was.object, now.object) {
        (None, None) => was.page == now.page && was.rect == now.rect && was.view == now.view,
        (was, now) => was == now,
    }
}

fn options(name: &'static str) -> QueueOptions {
    QueueOptions { lanes: if cfg!(target_arch = "wasm32") { 0 } else { 1 }, name, ..QueueOptions::default() }
}

impl Model {
    fn new(id: u64) -> Self {
        Model {
            id,
            state: State::Loading,
            asked_read: false,
            texture: None,
            drawn: None,
            asked: None,
            grabbed: None,
            moving_until: 0.0,
            seen: f64::INFINITY,
        }
    }

    fn scene(&self) -> Option<&Scene> {
        match &self.state {
            State::Ready(view) => Some(&view.scene),
            State::Loading | State::Failed(_) => None,
        }
    }

    /// What its meshes hold.
    fn bytes(&self) -> usize {
        self.scene().map_or(0, |scene| scene.bytes)
    }
}

impl View {
    /// The view `annot` opens `scene` on: the one its file saved, else the whole model from the front, right and above.
    fn opening(scene: Arc<Scene>, annot: &Annot3d) -> Result<View, String> {
        let [x0, y0, x1, y1] = annot.rect.map(f64::from);
        let centre = scene.bounds.centre();
        let saved = annot
            .view
            .and_then(|v| Camera::from_view(v.camera_to_world, v.center_of_orbit, lens(v.projection), [x1 - x0, y1 - y0], centre).ok())
            .and_then(|camera| Orbit::from_camera(&camera, centre));
        let home = saved.unwrap_or_else(|| Orbit::named(NamedView::Isometric, true, Upright::default()));
        home.camera(&scene.bounds, scene.reach, 1.0).map_err(|e| e.to_string())?;
        Ok(View { scene, orbit: home, home })
    }

    /// Turns the model by `[right, down]` radians, as if the pointer held its front.
    fn turn(&mut self, [right, down]: [f64; 2]) {
        self.orbit.turn(-right, down);
    }

    /// Moves the model by `[right, down]` picture heights.
    fn shift(&mut self, by: [f64; 2], frame: &Frame) {
        self.orbit.drag_by(&self.scene.bounds, self.scene.reach, frame.aspect, by);
    }

    /// Magnifies by `factor` about `offset`, picture heights right and up from the centre.
    fn zoom(&mut self, factor: f64, offset: [f64; 2], frame: &Frame) {
        self.orbit.zoom_at(&self.scene.bounds, self.scene.reach, frame.aspect, factor, offset);
    }

    /// The picture of the model for `frame` at `scale` pixels per point, its longest side at `most` pixels: coarser
    /// while it moves.
    fn look(&self, annot: &Annot3d, frame: &Frame, scale: f32, most: f32, moving: bool) -> Result<Look, String> {
        let camera = self.orbit.camera(&self.scene.bounds, self.scene.reach, frame.aspect).map_err(|e| e.to_string())?;
        let side = frame.size() * scale;
        let most = if moving { most.min(MAX_MOVING_SIDE) } else { most };
        let fit = (most / side.max_elem()).min(1.0);
        // At least 1 and at most `MAX_SIDE`, so the casts are exact.
        let size = [side.x, side.y].map(|v| (v * fit).round().clamp(1.0, MAX_SIDE) as u32);
        let background = annot.view.and_then(|v| v.background).map_or(RenderOptions::default().background, |[r, g, b]| {
            let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
            [byte(r), byte(g), byte(b), 255]
        });
        Ok(Look { camera, size, background })
    }
}

impl Scene {
    /// Reads and places the model `read` gives, unless its stream is the one hashed `known`.
    fn read(read: impl FnOnce() -> Result<pdfcraft_engine::model3d::Model3d, String>, known: Option<u64>) -> Result<Read, Unreadable> {
        let model = read().map_err(Unreadable::Because)?;
        if model.kind != Model3dKind::Prc {
            return Err(Unreadable::NotPrc);
        }
        let mut hasher = DefaultHasher::new();
        model.data.hash(&mut hasher);
        let hash = hasher.finish();
        if known == Some(hash) {
            return Ok(Read::Same);
        }
        let prc = craft_prc::PrcFile::parse(&model.data).map_err(|e| Unreadable::Because(e.to_string()))?;
        let meshes = assemble(&prc).map_err(|e| Unreadable::Because(e.to_string()))?;
        let bounds = Bounds::of(&meshes).ok_or(Unreadable::Empty)?;
        let reach = reach(&meshes, &bounds);
        let bytes = meshes.iter().map(bytes_of).sum();
        Ok(Read::New(Arc::new(Scene { meshes, bounds, reach, hash, bytes })))
    }

    fn draw(&self, look: &Look) -> Result<ColorImage, String> {
        let [width, height] = look.size;
        let options = RenderOptions { width, height, background: look.background, ..RenderOptions::default() };
        let image = render(&self.meshes, &look.camera, &options).map_err(|e| e.to_string())?;
        Ok(ColorImage::from_rgba_unmultiplied([image.width as usize, image.height as usize], &image.rgba))
    }
}

/// What `placed` holds, in bytes.
fn bytes_of(placed: &WorldMesh) -> usize {
    let mesh = &placed.mesh;
    size_of::<WorldMesh>()
        + size_of_val(mesh.positions.as_slice())
        + size_of_val(mesh.triangles.as_slice())
        + size_of_val(mesh.faces.as_slice())
        + size_of_val(mesh.normals.as_slice())
        + size_of_val(mesh.triangle_normals.as_slice())
        + size_of_val(mesh.triangle_styles.as_slice())
        + size_of_val(mesh.uvs.as_slice())
        + placed.triangle_colours.as_deref().map_or(0, size_of_val)
}

/// A PDF 3D view's projection as the renderer's lens.
fn lens(p: Projection3d) -> ViewLens {
    let side = |d: Dimension3d| match d {
        Dimension3d::Width => ViewSide::Width,
        Dimension3d::Height => ViewSide::Height,
        Dimension3d::Min => ViewSide::Min,
        Dimension3d::Max => ViewSide::Max,
    };
    match p {
        Projection3d::Perspective { fov, scaled } => ViewLens::Perspective { fov, side: side(scaled) },
        Projection3d::Orthographic { scale, scaled } => ViewLens::Orthographic { scale, side: side(scaled) },
    }
}

/// The parts of the models on `page`. With the Select tool (`select`) those of PRC models are Tab stops a click shows,
/// and that take drags once they show; the one with the key focus takes the wheel while the `pointer` is over it, and
/// anywhere else the wheel scrolls the page. A model in another format is a Tab stop that says why it can't be shown.
/// Under another tool the parts only name the models to a screen reader.
pub(crate) fn parts(views: &ModelViews, info: &DocInfo, page: usize, xf: &PageXform, pointer: Option<Pos2>, select: bool) -> Vec<PagePart> {
    let models = info.annots_3d.iter().filter(|m| m.page == page);
    models
        .filter_map(|model| {
            let key = (page, model.index);
            let frame = Frame::of(model, info, xf)?;
            // Only the part of it on its page: a box can reach past the page's edge.
            let bounds = egui::Rect::from_points(&frame.corners).intersect(xf.rect);
            let part = PagePart::new(Owner::Model3d { index: model.index }, page, HitShape::Rect(bounds), PageLayer::Model);
            let shown = views.shown(key);
            let notice = match shown {
                // The tip says it for the pointer alone, and goes once the model has the focus.
                Shown::Picture(_) if select => {
                    tl!("the arrow keys turn it, Shift+arrows move it, + and - zoom, Home goes back to the first view").to_owned()
                }
                _ => shown.notice(model.format),
            };
            let title = title(model.format);
            let part = part.named(if notice.is_empty() { title.to_owned() } else { format!("{title}: {notice}") });
            if !select {
                return Some(part.hover_only());
            }
            let part = part.focusable();
            if model.format != Format3d::Prc {
                return Some(part.hover_only());
            }
            let part = match views.models.get(&key) {
                Some(Model { state: State::Ready(_), grabbed, .. }) => {
                    let part = part.cursor(if grabbed.is_some() { CursorIcon::Grabbing } else { CursorIcon::Grab });
                    // Until the model is taken up: over one in use the tip would cover it.
                    if views.is_focused(key) {
                        part
                    } else {
                        part.tip(tl!("Drag to turn, Shift+drag to move, click then scroll to zoom, double-click to reset"))
                    }
                }
                _ => part.cursor(CursorIcon::PointingHand).passes_drag(),
            };
            // One not shown, loading or failed has nothing to zoom: the page scrolls.
            let ready = matches!(views.models.get(&key), Some(Model { state: State::Ready(_), .. }));
            let zooms = ready && views.is_focused(key) && pointer.is_some_and(|at| bounds.contains(at));
            Some(if zooms { part.takes_wheel() } else { part })
        })
        .filter(|part| matches!(&part.shape, HitShape::Rect(rect) if rect.is_positive()))
        .collect()
}

#[cfg(test)]
#[path = "model_view_tests.rs"]
mod tests;
