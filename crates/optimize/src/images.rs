//! Image resampling and recompression.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use pdfcraft_content::{Matrix, Pieces};
use std::sync::atomic::{AtomicU64, Ordering};

use pdfcraft_cos::{DecodeBudget, Dict, Document, ImageBudget, ObjRef, Object, Stream};

use crate::{Compression, ImageSettings, MonoCompression, MonoSettings, OptimizeError, Report, Settings, Stage};

/// Images with more pixels than this are left alone (memory).
pub(crate) const MAX_PIXELS: u64 = 80_000_000;

/// The bytes an image of one bit a pixel holds as stored: each row starts on a new byte, a byte for
/// each 8 samples and one for any left over. The monochrome step takes such an image while these
/// are no more than [`MAX_PIXELS`], as many as that many pixels of eight bits hold: a wide one up
/// to 640 million pixels (an A0 page at 600 ppi is about 560 million), where at eight bits a pixel
/// it would be left alone, and a strip one sample wide no taller than one of eight bits.
fn one_bit_bytes(w: u64, h: u64) -> u64 {
    w.div_ceil(8).saturating_mul(h)
}

/// The resources of a page, inherited from the page tree if the page has none.
pub(crate) fn page_resources(doc: &Document, page: ObjRef) -> Option<Dict> {
    held_page_resources(doc, page).map(|(resources, _)| resources)
}

/// [`page_resources`], and the object holding them: the page or the page-tree node they are
/// written in (inherited from), or the resources dictionary when it is an object of its own.
fn held_page_resources(doc: &Document, page: ObjRef) -> Option<(Dict, ObjRef)> {
    let mut node = Some(page);
    for _ in 0..64 {
        let n = node?;
        let d = doc.get(n).as_dict()?.clone();
        if let Some(r) = d.get(b"Resources") {
            return Some((doc.resolve(r).as_dict().cloned()?, r.as_ref().unwrap_or(n)));
        }
        node = d.reference(b"Parent");
    }
    None
}

/// The page content `contents` names, decoded against `budget` and joined. `None` when a stream
/// doesn't decode, is damaged partway or the budget runs out: the content is not all known.
pub(crate) fn content_bytes(doc: &Document, contents: &Object, budget: &mut DecodeBudget) -> Option<Vec<u8>> {
    let reads = budget.decode_contents_with_damage(doc, contents);
    let pieces = reads.into_iter().map(|read| read.ok().filter(|(_, damaged)| !damaged).map(|(data, _)| data)).collect::<Option<Vec<_>>>()?;
    Some(Pieces::join(&pieces).data().to_vec())
}

/// Forms nested deeper than this aren't followed.
const MAX_FORM_DEPTH: usize = 12;
/// Walks of a form already walked once (other scale or caller) before the measurement gives up.
/// Each form's first walk is free: their number is bounded by the file's object count.
const MAX_REWALKS: usize = 100_000;
/// Most image draws one page walk records (memory); a page past it is marked incomplete.
const MAX_DRAWS: usize = 20_000;

/// One drawing of an image: its bounding box in the page's user space.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Draw {
    pub image: ObjRef,
    /// `[x0, y0, x1, y1]`, the box of the unit square under the current matrix.
    pub rect: [f64; 4],
}

/// The images a page draws, in drawing order, with where each lands (user space).
pub(crate) struct PageDraws {
    pub draws: Vec<Draw>,
    /// A form the page draws holds text operators, so its text isn't in the page's own content.
    pub form_text: bool,
    /// Every drawing was found (no form nested too deeply, no content unreadable, under [`MAX_DRAWS`]).
    pub complete: bool,
}

/// State of one [`effective_resolutions`] pass.
struct Walk<'a> {
    doc: &'a Document,
    /// The forms being walked right now, outermost first: a form drawing one of these is a cycle.
    path: Vec<ObjRef>,
    /// Forms with their own resources already walked, by the linear part of their matrix and
    /// whether default colour spaces were in force. Drawing one again at the same scale (only
    /// moved) can't change any image's resolution.
    walked: HashSet<(ObjRef, [u64; 4], bool)>,
    /// Forms walked at least once.
    seen: HashSet<ObjRef>,
    rewalks: usize,
    /// Decoded bytes left for the page being walked.
    budget: DecodeBudget,
    /// False once a use may have been missed (depth or work limit).
    complete: bool,
    out: HashMap<ObjRef, ImageMeasurement>,
    /// Reports retain measurable uses separately from unusable transforms.
    reporting: bool,
    /// Record per-draw bounding boxes and detect text inside Form XObjects (for [`page_draws`]).
    collect_draws: bool,
    /// Every image drawing seen, in drawing order (at most [`MAX_DRAWS`]).
    draws: Vec<Draw>,
    /// A form drawn holds text operators.
    form_text: bool,
    /// Images drawn or listed at least once where `/DefaultGray` or `/DefaultRGB` is in force, by
    /// object number: a reference with another generation reaches the same image.
    defaults: HashSet<u32>,
    /// The references the walk followed to reach its images, and the pages and page-tree nodes
    /// whose resources it read.
    read: Read,
}

/// Where a walk read a reference: under a name in an `/XObject` dictionary (an image or a form),
/// as resources' `/XObject` dictionary, or as the `/Resources` of a page, node or form.
#[derive(Clone, PartialEq, Eq, Hash)]
enum Entry {
    Name(Vec<u8>),
    XObject,
    Resources,
}

/// The references a walk followed, by object number: (the object referred to, the object holding
/// the reference, where in it), and the pages and page-tree nodes whose resources it read.
#[derive(Default)]
struct Read {
    entries: HashSet<(u32, u32, Entry)>,
    roots: HashSet<u32>,
}

impl Walk<'_> {
    /// Record an image placement rectangle when collecting per-page draws, up to `MAX_DRAWS`.
    fn record_draw(&mut self, image: ObjRef, top: Matrix) {
        if !self.collect_draws {
            return;
        }
        if self.draws.len() >= MAX_DRAWS {
            self.complete = false;
            return;
        }
        let [a, b, c, d, e, f] = top.0;
        let xs = [e, a + e, c + e, a + c + e];
        let ys = [f, b + f, d + f, b + d + f];
        let lo = |v: &[f64; 4]| v.iter().copied().fold(f64::INFINITY, f64::min);
        let hi = |v: &[f64; 4]| v.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        self.draws.push(Draw { image, rect: [lo(&xs), lo(&ys), hi(&xs), hi(&ys)] });
    }

    /// Walk one content stream, recording each image's displayed resolution (pixels per inch, the
    /// smaller of the two axes) and descending into form XObjects. `holder` is the object holding
    /// `resources`. `defaults`: an enclosing stream's resources remap a device colour space.
    fn content(&mut self, data: &[u8], resources: &Dict, holder: ObjRef, ctm: Matrix, defaults: bool) {
        let doc = self.doc;
        let defaults = defaults || remaps_device_spaces(doc, resources);
        let xobjects = resources.get(b"XObject").map(|x| doc.resolve(x)).and_then(|x| x.as_dict().cloned()).unwrap_or_default();
        let xholder = match resources.get(b"XObject").and_then(Object::as_ref) {
            Some(x) => {
                self.read.entries.insert((x.num, holder.num, Entry::XObject));
                x
            }
            None => holder,
        };
        // Every entry counts as read, drawn here or not: content using these resources (a Type3
        // glyph without its own, say) draws it under the same defaults.
        for (name, v) in xobjects.iter() {
            if let Some(r) = v.as_ref() {
                self.read.entries.insert((r.num, xholder.num, Entry::Name(name.to_vec())));
                if defaults {
                    self.defaults.insert(r.num);
                }
            }
        }
        let mut stack = vec![ctm];
        for op in pdfcraft_content::parse(data).ops {
            let top = stack.last().copied().unwrap_or(ctm);
            match op.op.as_slice() {
                b"q" => stack.push(top),
                b"Q" if stack.len() > 1 => {
                    stack.pop();
                }
                b"cm" => {
                    if let Some(m) = Matrix::from_operands(&op.operands)
                        && let Some(t) = stack.last_mut()
                    {
                        *t = m.then(&top);
                    }
                }
                b"BT" if self.collect_draws && !self.path.is_empty() => {
                    self.form_text = true;
                }
                b"Do" => {
                    let Some(name) = op.name(0) else { continue };
                    let Some(r) = xobjects.get(name).and_then(Object::as_ref) else { continue };
                    let obj = doc.get(r);
                    let Object::Stream(s) = &*obj else { continue };
                    match s.dict.name(b"Subtype") {
                        Some(b"Image") => {
                            let (w, h) = (s.dict.int(b"Width").unwrap_or(0) as f64, s.dict.int(b"Height").unwrap_or(0) as f64);
                            self.record_draw(r, top);
                            let [a, b, c, d, _, _] = top.0;
                            let (sx, sy) = (a.hypot(b), c.hypot(d));
                            let measurable = w > 0.0 && h > 0.0 && sx > 1e-6 && sy > 1e-6;
                            let ppi = (w / (sx / 72.0)).min(h / (sy / 72.0));
                            let measurement = ImageMeasurement {
                                ppi,
                                pixels: [
                                    s.dict.int(b"Width").and_then(|n| n.try_into().ok()).unwrap_or(0),
                                    s.dict.int(b"Height").and_then(|n| n.try_into().ok()).unwrap_or(0),
                                ],
                                size_pt: [sx, sy],
                                in_form: !self.path.is_empty(),
                                unmeasurable: 0,
                            };
                            if self.reporting && (!measurable || !ppi.is_finite() || !sx.is_finite() || !sy.is_finite()) {
                                // An overflowing use must not erase a known low-resolution use.
                                // Direct unusable placements are counted by the page inventory.
                                let e = self.out.entry(r).or_insert(ImageMeasurement { ppi: f64::NAN, ..measurement });
                                if measurement.in_form {
                                    e.unmeasurable = e.unmeasurable.saturating_add(1);
                                }
                            } else if measurable {
                                let e = self.out.entry(r).or_insert(measurement);
                                if ppi < e.ppi || (self.reporting && !e.ppi.is_finite()) {
                                    *e = ImageMeasurement { unmeasurable: e.unmeasurable, ..measurement };
                                }
                            }
                            if defaults {
                                self.defaults.insert(r.num);
                            }
                        }
                        Some(b"Form") => self.form(r, s, (resources, holder), top, defaults),
                        _ => {}
                    }
                }
                _ => {}
            }
        }
    }

    /// Read the resources of page `p` and of each page-tree node above it, each of them a root: a
    /// node's resources are its inheriting pages' (every page is walked), or no page's.
    fn resources_above(&mut self, p: ObjRef) {
        let doc = self.doc;
        let mut node = Some(p);
        for _ in 0..64 {
            let Some(n) = node else { return };
            // A node met before had its own nodes above it read then.
            if !self.read.roots.insert(n.num) {
                return;
            }
            let Some(d) = doc.get(n).as_dict().cloned() else { return };
            if let Some(r) = d.get(b"Resources")
                && let Some(resources) = doc.resolve(r).as_dict().cloned()
            {
                let holder = match r.as_ref() {
                    Some(res) => {
                        self.read.entries.insert((res.num, n.num, Entry::Resources));
                        res
                    }
                    None => n,
                };
                self.content(&[], &resources, holder, Matrix([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]), false);
            }
            node = d.reference(b"Parent");
        }
    }

    /// Descend into form `r` drawn with `ctm` from a stream whose resources are `resources`, with
    /// the object holding them.
    fn form(&mut self, r: ObjRef, s: &Stream, (resources, holder): (&Dict, ObjRef), ctm: Matrix, defaults: bool) {
        if self.path.contains(&r) {
            return;
        }
        if self.path.len() >= MAX_FORM_DEPTH {
            self.complete = false;
            return;
        }
        let doc = self.doc;
        let m = s.dict.get(b"Matrix").map(|m| doc.resolve(m)).and_then(|m| m.as_array().map(|a| Matrix::from_operands(a))).flatten();
        let inner = m.unwrap_or(Matrix([1.0, 0.0, 0.0, 1.0, 0.0, 0.0])).then(&ctm);
        let own = s.dict.get(b"Resources").map(|r| doc.resolve(r)).and_then(|r| r.as_dict().cloned());
        // A form without resources uses its caller's, so the same form can draw other images.
        // When collecting draw rects for slide flattening, each placement has its own translation,
        // so forms must not be skipped by linear matrix alone.
        if own.is_some() && !self.collect_draws {
            let [a, b, c, d, ..] = inner.0;
            if !self.walked.insert((r, [a.to_bits(), b.to_bits(), c.to_bits(), d.to_bits()], defaults)) {
                return;
            }
        }
        if !self.seen.insert(r) {
            if self.rewalks >= MAX_REWALKS {
                self.complete = false;
                return;
            }
            self.rewalks += 1;
        }
        if !self.budget.enter_form() {
            self.complete = false;
            return;
        }
        let Ok((data, false)) = self.budget.decode_with_damage(doc, s, usize::MAX) else {
            self.complete = false;
            return;
        };
        self.path.push(r);
        match &own {
            Some(own) => {
                let own_holder = match s.dict.get(b"Resources").and_then(Object::as_ref) {
                    Some(res) => {
                        self.read.entries.insert((res.num, r.num, Entry::Resources));
                        res
                    }
                    None => r,
                };
                self.content(&data, own, own_holder, inner, defaults);
            }
            None => self.content(&data, resources, holder, inner, defaults),
        }
        self.path.pop();
    }
}

/// Whether `resources` remap a device colour space an image may be moved between, so that the
/// same samples would be drawn otherwise: `/DefaultGray` or `/DefaultRGB` (ISO 32000-2 §8.6.5.6).
fn remaps_device_spaces(doc: &Document, resources: &Dict) -> bool {
    let spaces = resources.get(b"ColorSpace").map(|c| doc.resolve(c));
    spaces.as_deref().and_then(Object::as_dict).is_some_and(|c| c.contains(b"DefaultGray") || c.contains(b"DefaultRGB"))
}

/// Every image drawing of `page` with its bounding box in user space.
pub(crate) fn page_draws(doc: &Document, page: ObjRef) -> PageDraws {
    let mut walk = Walk {
        doc,
        path: Vec::new(),
        walked: HashSet::new(),
        seen: HashSet::new(),
        rewalks: 0,
        budget: DecodeBudget::page(),
        complete: true,
        out: HashMap::new(),
        reporting: false,
        collect_draws: true,
        draws: Vec::new(),
        form_text: false,
        defaults: HashSet::new(),
        read: Read::default(),
    };
    let Some(dict) = doc.get(page).as_dict().cloned() else {
        return PageDraws { draws: Vec::new(), form_text: false, complete: true };
    };
    let Some(contents) = dict.get(b"Contents") else {
        return PageDraws { draws: Vec::new(), form_text: false, complete: true };
    };
    let (res, holder) = held_page_resources(doc, page).unwrap_or_else(|| (Dict::default(), page));
    walk.budget = DecodeBudget::page();
    let Some(data) = content_bytes(doc, contents, &mut walk.budget) else {
        return PageDraws { draws: Vec::new(), form_text: false, complete: false };
    };
    walk.content(&data, &res, holder, Matrix([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]), false);
    PageDraws { draws: walk.draws, form_text: walk.form_text, complete: walk.complete }
}

/// Largest longest-side dimension (in pixels) among all `/Subtype /Image` streams in `doc`.
pub(crate) fn max_image_longest_side(doc: &Document) -> u32 {
    let mut max_dim = 0u32;
    for num in doc.object_numbers() {
        let r = ObjRef::new(num, doc.generation(num));
        let obj = doc.get(r);
        let Object::Stream(s) = &*obj else { continue };
        if s.dict.name(b"Subtype") != Some(b"Image") {
            continue;
        }
        let w = s.dict.int(b"Width").and_then(|v| u32::try_from(v).ok()).unwrap_or(0);
        let h = s.dict.int(b"Height").and_then(|v| u32::try_from(v).ok()).unwrap_or(0);
        max_dim = max_dim.max(w.max(h));
    }
    max_dim
}

/// The effective resolution (ppi) of every image drawn by `pages`: the smallest over its uses.
///
/// If forms nest too deeply, are drawn too many times, or a page's or form's content doesn't
/// decode within its budget or is damaged partway, every image is given `INFINITY` (never
/// resampled), since its largest use may be among those missed.
pub fn effective_resolutions(doc: &Document, pages: &[ObjRef]) -> HashMap<ObjRef, f64> {
    let Ok((images, ..)) = walk_pages(doc, pages, false, &mut |_| true) else { return HashMap::new() };
    images.into_iter().map(|(r, image)| (r, image.ppi)).collect()
}

/// An image's lowest-resolution placement, with dimensions from that same use.
#[derive(Clone, Copy, Debug)]
pub struct ImageMeasurement {
    /// Minimum pixels per inch over measurable uses; NaN if none, infinity if the walk was incomplete.
    pub ppi: f64,
    /// Pixel dimensions, or zero for a dimension outside the supported `u32` range.
    pub pixels: [u32; 2],
    /// Length of each transformed image axis in physical points, including the page's UserUnit.
    pub size_pt: [f64; 2],
    /// Whether the selected placement is inside a Form rather than directly on the page.
    pub in_form: bool,
    /// Unmeasurable Form placements encountered separately from the selected finite use.
    pub unmeasurable: usize,
}

/// The lowest-ppi measurable placement, retaining its dimensions and counting unusable Form uses.
/// On a tie the first placement wins. Dimensions must not be used when `ppi` is not finite.
pub fn image_measurements(doc: &Document, pages: &[ObjRef]) -> HashMap<ObjRef, ImageMeasurement> {
    let Ok((images, ..)) = walk_pages(doc, pages, true, &mut |_| true) else { return HashMap::new() };
    images
}

/// What a walk of the pages found: each image's resolution, the images under remapped device
/// spaces, and the references followed.
type PagesWalked = (HashMap<ObjRef, ImageMeasurement>, HashSet<u32>, Read);

/// [`effective_resolutions`], the images drawn or listed where `/DefaultGray` or `/DefaultRGB` is
/// in force, by object number (all of them when a use may have been missed), and the references
/// followed to reach them.
///
/// `tick` hears how many pages are done, and stops the walk by returning false.
fn walk_pages(doc: &Document, pages: &[ObjRef], reporting: bool, tick: &mut dyn FnMut(usize) -> bool) -> Result<PagesWalked, OptimizeError> {
    let mut walk = Walk {
        doc,
        path: Vec::new(),
        walked: HashSet::new(),
        seen: HashSet::new(),
        rewalks: 0,
        budget: DecodeBudget::page(),
        complete: true,
        out: HashMap::new(),
        reporting,
        collect_draws: false,
        draws: Vec::new(),
        form_text: false,
        defaults: HashSet::new(),
        read: Read::default(),
    };
    for (done, p) in pages.iter().enumerate() {
        if !tick(done) {
            return Err(OptimizeError::Cancelled);
        }
        let Some(dict) = doc.get(*p).as_dict().cloned() else { continue };
        let page = pdfcraft_model::Page { obj: *p, dict };
        walk.resources_above(*p);
        let Some(contents) = page.dict.get(b"Contents") else { continue };
        let (res, holder) = held_page_resources(doc, *p).unwrap_or_else(|| (Dict::default(), *p));
        walk.budget = DecodeBudget::page();
        let Some(data) = content_bytes(doc, contents, &mut walk.budget) else {
            walk.complete = false;
            continue;
        };
        // Content coordinates are in page units; image resolution is in physical inches.
        let unit = page.user_unit(doc);
        walk.content(&data, &res, holder, Matrix([unit, 0.0, 0.0, unit, 0.0, 0.0]), false);
    }
    if !walk.complete {
        walk.out.values_mut().for_each(|v| v.ppi = f64::INFINITY);
        walk.defaults.extend(walk.out.keys().map(|r| r.num));
    }
    Ok((walk.out, walk.defaults, walk.read))
}

/// Whether image `r` is one [`one_bit`] may make grey: eight-bit `DeviceRGB`, not in an image codec.
fn device_rgb(doc: &Document, r: ObjRef) -> bool {
    let Object::Stream(s) = &*doc.get(r) else { return false };
    let cs = s.dict.get(b"ColorSpace").map(|cs| doc.resolve(cs));
    let codec =
        s.filters().iter().any(|(f, _)| matches!(f, pdfcraft_filters::Filter::Dct | pdfcraft_filters::Filter::Jpx | pdfcraft_filters::Filter::Jbig2));
    s.dict.int(b"BitsPerComponent") == Some(8)
        && !codec
        && cs.as_deref().and_then(Object::as_name).is_some_and(|n| matches!(n, b"DeviceRGB" | b"RGB"))
}

/// Whether image `r` is indexed: its palette says which of its samples is dark ([`dark_is_one`]),
/// which default colour spaces in force where it is drawn may change.
fn indexed(doc: &Document, r: ObjRef) -> bool {
    let Object::Stream(s) = &*doc.get(r) else { return false };
    let cs = s.dict.get(b"ColorSpace").map(|cs| doc.resolve(cs));
    matches!(cs.as_deref(), Some(Object::Array(a)) if matches!(family(doc, a).as_deref().and_then(Object::as_name), Some(b"Indexed")))
}

/// The first entry of colour space array `a`, its family, read through a reference.
fn family(doc: &Document, a: &[Object]) -> Option<Arc<Object>> {
    a.first().map(|f| doc.resolve(f))
}

/// Call `f` with every reference in `o`, a dictionary's or array's included, a stream's dictionary
/// too, but not those in objects referred to.
fn each_ref(o: &Object, mut f: impl FnMut(ObjRef)) {
    // Direct objects nest finitely (the parser builds trees), so this ends.
    let mut stack = vec![o];
    while let Some(o) = stack.pop() {
        match o {
            Object::Ref(r) => f(*r),
            Object::Dict(d) => stack.extend(d.iter().map(|(_, v)| v)),
            Object::Array(a) => stack.extend(a),
            Object::Stream(s) => stack.extend(s.dict.iter().map(|(_, v)| v)),
            _ => {}
        }
    }
}

/// The images among `images` (by object number) that may be drawn beyond what the walk read:
/// some object the document uses refers to the image, or to an object on the way to it from a
/// page (an `/XObject` dictionary, resources, a form), other than as the page and form resources
/// the walk read do. So an annotation's appearance, a pattern, a Type3 glyph or a soft mask's
/// group drawing it, directly or through resources or a form it shares with a page, counts, as
/// other default colour spaces may be in force there, and so does any other reference (another
/// image's `/Alternates`, say). Objects nothing reaches from the trailer don't count.
fn used_elsewhere(doc: &Document, images: &HashSet<u32>, read: &Read) -> HashSet<u32> {
    if images.is_empty() {
        return HashSet::new();
    }
    let targets: HashSet<u32> = read.entries.iter().map(|(target, ..)| *target).collect();
    // References to each object the walk followed, by the object holding them.
    let mut held: HashMap<u32, HashMap<u32, usize>> = HashMap::new();
    let mut queue: Vec<u32> = Vec::new();
    let mut visited = HashSet::new();
    for (_, v) in doc.trailer().iter() {
        each_ref(v, |r| queue.push(r.num));
    }
    while let Some(num) = queue.pop() {
        if !visited.insert(num) {
            continue;
        }
        let obj = doc.get(ObjRef::new(num, doc.generation(num)));
        each_ref(&obj, |r| {
            if targets.contains(&r.num) {
                *held.entry(r.num).or_default().entry(num).or_default() += 1;
            }
            if !visited.contains(&r.num) {
                queue.push(r.num);
            }
        });
    }
    let mut seen: HashMap<(u32, u32), usize> = HashMap::new();
    for (target, holder, _) in &read.entries {
        *seen.entry((*target, *holder)).or_default() += 1;
    }
    // Covered: every reference to it is one the walk followed, held by a page or node, or by an
    // object covered in turn. Everything the walk reached starts covered, and whatever has a
    // reference it didn't follow, or is held by an object taken out, is taken out, until nothing
    // more is. Content beyond what the walk read has to refer to an object on its way to the
    // image, which takes out everything after it; a cycle the walk read whole stays covered.
    let mut holds: HashMap<u32, Vec<u32>> = HashMap::new();
    for (target, holders) in &held {
        for h in holders.keys() {
            holds.entry(*h).or_default().push(*target);
        }
    }
    let mut covered: HashSet<u32> = held.keys().copied().collect();
    let passes = |t: u32, covered: &HashSet<u32>| {
        held.get(&t)
            .is_some_and(|holders| holders.iter().all(|(h, n)| seen.get(&(t, *h)) == Some(n) && (read.roots.contains(h) || covered.contains(h))))
    };
    let mut check: Vec<u32> = covered.iter().copied().collect();
    while let Some(t) = check.pop() {
        if covered.contains(&t) && !passes(t, &covered) {
            covered.remove(&t);
            check.extend(holds.get(&t).into_iter().flatten().copied());
        }
    }
    images.iter().copied().filter(|i| !covered.contains(i)).collect()
}

/// Colour components of a colour space PdfCraft resamples: gray (1) or RGB (3).
pub(crate) fn components(doc: &Document, cs: &Object) -> Option<usize> {
    let cs = doc.resolve(cs);
    match &*cs {
        Object::Name(n) => match n.as_slice() {
            b"DeviceGray" | b"G" => Some(1),
            b"DeviceRGB" | b"RGB" => Some(3),
            _ => None,
        },
        Object::Array(a) => match a.first()?.as_name()? {
            b"ICCBased" => match &*doc.resolve(a.get(1)?) {
                Object::Stream(icc) => match icc.dict.int(b"N")? {
                    1 => Some(1),
                    3 => Some(3),
                    _ => None,
                },
                _ => None,
            },
            b"CalGray" => Some(1),
            b"CalRGB" => Some(3),
            _ => None,
        },
        _ => None,
    }
}

pub(crate) fn is_dct(s: &Stream) -> Option<bool> {
    match s.dict.get(b"Filter") {
        None => Some(false),
        Some(Object::Name(n)) => match n.as_slice() {
            b"DCTDecode" | b"DCT" => Some(true),
            b"FlateDecode" | b"Fl" | b"LZWDecode" | b"LZW" | b"RunLengthDecode" | b"RL" | b"ASCII85Decode" | b"A85" | b"ASCIIHexDecode" | b"AHx" => {
                Some(false)
            }
            _ => None,
        },
        Some(Object::Array(a)) => {
            let names: Vec<&[u8]> = a.iter().filter_map(Object::as_name).collect();
            if names.len() != a.len() {
                return None;
            }
            match names.as_slice() {
                [b"DCTDecode" | b"DCT"] => Some(true),
                n if n.iter().all(|f| {
                    matches!(
                        *f,
                        b"FlateDecode"
                            | b"Fl"
                            | b"LZWDecode"
                            | b"LZW"
                            | b"RunLengthDecode"
                            | b"RL"
                            | b"ASCII85Decode"
                            | b"A85"
                            | b"ASCIIHexDecode"
                            | b"AHx"
                    )
                }) =>
                {
                    Some(false)
                }
                _ => None,
            }
        }
        _ => None,
    }
}

#[cfg(test)]
thread_local! {
    /// Pixels decoded, for the tests that keep an image from being decoded for nothing.
    static DECODED_PIXELS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Counts `n` decoded pixels (tests only).
#[inline]
fn count_decoded(_n: u64) {
    #[cfg(test)]
    DECODED_PIXELS.with(|c| c.set(c.get().saturating_add(_n)));
}

/// 8-bit samples of an image (`n` components), decoded, with `/DecodeParms` given by reference
/// too ([`Document::with_direct_parms`]): read without them, a predictor's tag bytes would shift
/// every row, and the image would be written back wrong. `None` for a JPEG whose colour transform
/// readers may disagree about ([`ycc_encoded`]), and for data that decodes past what the samples
/// can need ([`allowance`]).
pub(crate) fn pixels(doc: &Document, s: &Stream, n: usize, budget: &mut ImageBudget) -> Option<Vec<u8>> {
    let (w, h) = (u32::try_from(s.dict.int(b"Width")?).ok()?, u32::try_from(s.dict.int(b"Height")?).ok()?);
    if w == 0 || h == 0 || u64::from(w) * u64::from(h) > MAX_PIXELS {
        return None;
    }
    let bytes = usize::try_from(w).ok()?.checked_mul(usize::try_from(h).ok()?)?.checked_mul(n)?;
    if is_dct(s)? {
        // The colour transform matters to three components only (§7.4.8). CMYK and YCCK JPEGs
        // never get here: the colour space check excludes them. The JPEG's own size must be the
        // dictionary's: `jpeg_samples` refuses another from its header, before any pixels.
        let ycc = n == 3 && ycc_encoded(doc, s)?;
        if !budget.pay_jpeg(u64::try_from(bytes).ok()?, &s.raw) {
            return None;
        }
        let v = jpeg_samples(&s.raw, usize::try_from(w).ok()?, usize::try_from(h).ok()?, n, ycc)?;
        count_decoded(u64::from(w) * u64::from(h));
        (v.len() == bytes).then_some(v)
    } else {
        let v = budget.decode_filters(doc, s, allowance(bytes, h)?).ok()?;
        Some(v.get(..bytes)?.to_vec())
    }
}

/// How far an image of `bytes` samples in `rows` rows is decoded: a filter stage may produce up
/// to three bytes for each of them and of a PNG predictor's bytes a row (ASCIIHex text under
/// Flate, its two digits a byte broken into lines or spaced). More can only be a decompression
/// bomb, and the image is left alone.
pub(crate) fn allowance(bytes: usize, rows: u32) -> Option<usize> {
    bytes.checked_add(usize::try_from(rows).ok()?)?.checked_mul(3)?.checked_add(4096)
}

/// Whether the samples of a three-component JPEG are YCbCr, to be converted to RGB (ISO 32000-2
/// §7.4.8). An Adobe APP14 marker's transform flag says so, overriding the filter's
/// /ColorTransform; without a marker /ColorTransform does, 1 (YCbCr) by default.
///
/// `None`, so the image is left as it is, when readers may disagree: the marker and
/// /ColorTransform contradict each other (PdfCraft's renderer lets /ColorTransform 0 win where
/// the standard lets the marker win), either holds a value other than 0 or 1, or the parameters
/// or the JPEG's segments can't be read.
pub(crate) fn ycc_encoded(doc: &Document, s: &Stream) -> Option<bool> {
    let entry = color_transform(doc, s)?;
    match adobe_transform(&s.raw)? {
        Some(t @ (0 | 1)) => entry.is_none_or(|c| c == i64::from(t)).then_some(t == 1),
        Some(_) => None,
        None => match entry {
            None | Some(1) => Some(true),
            Some(0) => Some(false),
            Some(_) => None,
        },
    }
}

/// The /ColorTransform of a JPEG stream's filter parameters: `Some(None)` without one. `None`
/// if it isn't an integer, or the parameters aren't a dictionary paired with the filter as
/// §7.4 pairs them (a dictionary for a filter name, a one-element array for a one-filter array).
fn color_transform(doc: &Document, s: &Stream) -> Option<Option<i64>> {
    let Some(parms) = s.dict.get(b"DecodeParms") else { return Some(None) };
    let parms = doc.resolve(parms);
    let parms = match (s.dict.get(b"Filter"), &*parms) {
        (Some(Object::Array(_)), Object::Array(a)) if a.len() == 1 => doc.resolve(a.first()?),
        (Some(Object::Name(_)), _) | (_, Object::Null) => parms.clone(),
        _ => return None,
    };
    match &*parms {
        Object::Null => Some(None),
        Object::Dict(d) => match d.get(b"ColorTransform").map(|c| doc.resolve(c)).as_deref() {
            None => Some(None),
            Some(Object::Int(c)) => Some(Some(*c)),
            Some(_) => None,
        },
        _ => None,
    }
}

/// Markers and fill bytes [`adobe_transform`] reads before the first scan, at most. Encoders
/// write a few dozen segments.
const MAX_HEADER_STEPS: usize = 4096;

/// The transform flag of a JPEG's Adobe APP14 segment (0: samples stored as they are,
/// 1: YCbCr, 2: YCCK), the last one if there are several, as decoders read them; `Some(None)`
/// without one. `None` if the segments before the first scan can't be read, which includes a
/// stray byte between segments and a header of more than [`MAX_HEADER_STEPS`] steps.
///
/// Each step reads one marker or fill byte and jumps over its segment, so the work is bounded
/// by the step count, not by the size of the stream. That matters: Optimize asks again for every
/// group of fragments it tries, and the same image can be drawn many times.
fn adobe_transform(data: &[u8]) -> Option<Option<u8>> {
    jpeg_header_info(data).map(|(flag, _)| flag)
}

fn jpeg_header_info(data: &[u8]) -> Option<(Option<u8>, bool)> {
    if data.get(..2)? != [0xFF, 0xD8] {
        return None;
    }
    let mut flag = None;
    let mut rgb_ids = false;
    let mut i = 2usize;
    // Reading past the end returns.
    for _ in 0..MAX_HEADER_STEPS {
        // Decoders skip stray bytes between segments, but a stream can hold megabytes of them
        // and each would be a step: the header counts as unreadable and the image is left as
        // it is.
        if *data.get(i)? != 0xFF {
            return None;
        }
        let marker = *data.get(i.checked_add(1)?)?;
        match marker {
            // A fill byte before the marker.
            0xFF => i = i.checked_add(1)?,
            // The first scan (or the end): no header segments after it.
            0xDA | 0xD9 => return Some((flag, rgb_ids)),
            // Markers without a segment: TEM, RSTn, SOI.
            0x01 | 0xD0..=0xD8 => i = i.checked_add(2)?,
            _ => {
                let len = usize::from(u16::from_be_bytes([*data.get(i.checked_add(2)?)?, *data.get(i.checked_add(3)?)?]));
                // The length counts its own two bytes: anything shorter is malformed.
                let end = i.checked_add(2)?.checked_add(len)?;
                let segment = data.get(i.checked_add(4)?..end)?;
                if marker == 0xEE
                    && let Some(rest) = segment.strip_prefix(b"Adobe")
                {
                    // Version, flags0 and flags1 (two bytes each), then the transform flag.
                    flag = Some(*rest.get(6)?);
                } else if matches!(marker, 0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF) && segment.get(5) == Some(&3) {
                    rgb_ids = [segment.get(6).copied(), segment.get(9).copied(), segment.get(12).copied()] == [Some(b'R'), Some(b'G'), Some(b'B')];
                }
                i = end;
            }
        }
    }
    None
}

/// 8-bit samples of a JPEG `w` × `h` with `n` components (grey or RGB): YCbCr converted to RGB
/// if `ycc`, otherwise the samples as stored. `None` if the JPEG doesn't match (size or number
/// of components), is too large, or its decoder reads the samples otherwise (for example
/// components named R, G and B, which decoders take as stored, while `ycc` says YCbCr).
fn jpeg_samples(data: &[u8], w: usize, h: usize, n: usize, ycc: bool) -> Option<Vec<u8>> {
    if (w.checked_mul(h)? as u64) > MAX_PIXELS {
        return None;
    }
    if ycc && n == 3 && jpeg_header_info(data)?.1 {
        return None;
    }
    let mut limits = craft_jpeg::Limits::default();
    limits.max_pixels = MAX_PIXELS;
    let dec = craft_jpeg::decode(data, &limits, if ycc { Some(1) } else { Some(0) }).ok()?;
    if (dec.width as usize, dec.height as usize) != (w, h) || usize::from(dec.components) != n {
        return None;
    }
    let craft_jpeg::Samples::U8(px) = dec.samples else {
        return None;
    };
    (px.len() == w.checked_mul(h)?.checked_mul(n)?).then_some(px)
}

pub(crate) fn resample(px: &[u8], n: usize, w: u32, h: u32, nw: u32, nh: u32) -> Option<Vec<u8>> {
    Some(match n {
        1 => scaled(&image::GrayImage::from_raw(w, h, px.to_vec())?, nw, nh).into_raw(),
        _ => scaled(&image::RgbImage::from_raw(w, h, px.to_vec())?, nw, nh).into_raw(),
    })
}

/// `img` scaled to `w` × `h`. Scaling goes down first, through a buffer of `img`'s width by `h` at
/// 16 bytes a pixel, which a soft mask of other proportions than its image can make larger than
/// any machine: 1,000,000 × 1 resampled to 4 × 100,000 asks for 1.6 TB, and that aborts the
/// process. Such a one is scaled across first, which holds no more pixels than one of the two has.
/// Past a quarter over the larger of them, so that rounding leaves a picture of the same shape as
/// it was.
fn scaled<P: image::Pixel<Subpixel = u8> + 'static>(img: &image::ImageBuffer<P, Vec<u8>>, w: u32, h: u32) -> image::ImageBuffer<P, Vec<u8>> {
    use image::imageops::{FilterType, resize};
    let (iw, ih) = (u64::from(img.width()), u64::from(img.height()));
    let largest = (iw * ih).max(u64::from(w) * u64::from(h));
    if (iw * u64::from(h)).saturating_mul(4) > largest.saturating_mul(5) {
        resize(&resize(img, w, img.height(), FilterType::CatmullRom), w, h, FilterType::CatmullRom)
    } else {
        resize(img, w, h, FilterType::CatmullRom)
    }
}

pub(crate) fn jpeg(px: &[u8], n: usize, w: u32, h: u32, quality: u8) -> Option<Vec<u8>> {
    let layout = if n == 1 { craft_image_codecs::ChannelLayout::Gray } else { craft_image_codecs::ChannelLayout::Rgb };
    let img = craft_image_codecs::Image::from_u8(w, h, layout, px.to_vec()).ok()?;
    let opts = craft_image_codecs::EncodeOptions {
        jpeg_quality: quality.clamp(1, 100),
        jpeg_format: craft_image_codecs::JpegFormat::Optimized,
        embed_icc: false,
        embed_metadata: false,
        ..Default::default()
    };
    craft_image_codecs::encode(&img, craft_image_codecs::Format::Jpeg, &opts).ok()
}

/// Whether [`pixels`] reads `s` as it is drawn: a codec it decodes, no decode array that
/// changes anything, and for an RGB JPEG a colour transform readers agree on. `None` when the
/// colour space isn't grey or RGB.
pub(crate) fn decodable(doc: &Document, s: &Stream) -> Option<bool> {
    let n = components(doc, s.dict.get(b"ColorSpace")?)?;
    let dct = is_dct(s);
    Some(
        dct.is_some()
            && s.dict.get(b"Decode").is_none_or(|d| is_identity_decode(doc, d, n))
            && (n != 3 || dct == Some(false) || ycc_encoded(doc, s).is_some()),
    )
}

/// Whether `decode` is the default decode array for `n` components ([0 1] each), which changes
/// nothing. Scanners write it on page images (#490).
pub(crate) fn is_identity_decode(doc: &Document, decode: &Object, n: usize) -> bool {
    is_identity_decode_range(doc, decode, n, 1.0)
}

/// Whether `decode` is `[0 hi_expected]` repeated `n` times.
fn is_identity_decode_range(doc: &Document, decode: &Object, n: usize, hi_expected: f64) -> bool {
    let decode = doc.resolve(decode);
    let Some(a) = decode.as_array() else { return false };
    a.len() == 2 * n
        && a.chunks(2)
            .all(|p| matches!(p, [lo, hi] if doc.resolve(lo).as_f64() == Some(0.0) && doc.resolve(hi).as_f64() == Some(hi_expected)))
}

/// A new image stream from 8-bit samples: the original dictionary with the new size and filter.
/// A decode array is dropped: only images without one, or with the default one, get here. So are
/// the filter parameters: the samples are decoded, and a JPEG written here is plain YCbCr with no
/// Adobe marker, which is what a missing /ColorTransform means.
fn image_stream(old: &Dict, px: &[u8], n: usize, w: u32, h: u32, compression: Compression, was_dct: bool) -> Option<Stream> {
    let mut d = old.clone();
    for k in [&b"Filter"[..], b"DecodeParms", b"Decode", b"Length", b"DL", b"SMaskInData"] {
        d.remove(k);
    }
    d.set(b"Width".to_vec(), Object::Int(w as i64));
    d.set(b"Height".to_vec(), Object::Int(h as i64));
    d.set(b"BitsPerComponent".to_vec(), Object::Int(8));
    let use_jpeg = match compression {
        Compression::Jpeg(_) => true,
        Compression::Flate => false,
        Compression::Retain => was_dct,
    };
    if use_jpeg {
        let q = match compression {
            Compression::Jpeg(q) => q,
            _ => 80,
        };
        let data = jpeg(px, n, w, h, q)?;
        d.set(b"Filter".to_vec(), Object::name("DCTDecode"));
        Some(Stream::from_raw(d, data))
    } else {
        Some(Stream::flate(d, px))
    }
}

/// Whether a `/Mask` value is a stencil mask: an image that says `/ImageMask true`.
fn is_stencil(doc: &Document, mask: &Object) -> bool {
    matches!(&*doc.resolve(mask), Object::Stream(s) if matches!(s.dict.get(b"ImageMask"), Some(Object::Bool(true))))
}

/// Work-budget multiplier for JPEG 2000 decoding (wavelet + MQ decoding costs more per sample
/// than Huffman DCT).
const JPX_WORK: u64 = 12;
/// Maximum working allocation passed to `craft_image_codecs` when decoding a JPEG 2000 stream.
const MAX_JPX_ALLOC: u64 = 512 * 1024 * 1024;

/// How an image's samples are read: its component count once decoded (if known before decoding),
/// and the codec or colour space that needs more than [`pixels`]. Images PdfCraft only reads when
/// [`Settings::extended_formats`] is on (JPEG 2000, palette images) get a kind of their own.
#[derive(Clone)]
pub(crate) struct Desc {
    /// Known channel count (`Some(1)` or `Some(3)`), or `None` for a `/JPXDecode` image without a
    /// PDF `/ColorSpace` whose channel count comes from the codestream itself.
    pub n: Option<usize>,
    kind: Kind,
}

#[derive(Clone)]
enum Kind {
    /// 8-bit grey or RGB in a codec [`pixels`] decodes.
    Plain,
    /// JPEG 2000 (`/JPXDecode`).
    Jpx,
    /// A palette (`/Indexed`) image: `bpc` bits per index, `palette` holds `n` bytes per entry.
    Indexed { base: Object, palette: Vec<u8>, hival: usize, bpc: usize },
}

/// Whether `s` is a JPEG 2000 image: `/JPXDecode` as its only filter.
fn is_jpx(s: &Stream) -> bool {
    match s.dict.get(b"Filter") {
        Some(Object::Name(n)) => n.as_slice() == b"JPXDecode",
        Some(Object::Array(a)) => matches!(a.as_slice(), [Object::Name(n)] if n.as_slice() == b"JPXDecode"),
        _ => false,
    }
}

/// Whether colour space `cs` is a device space (`DeviceGray`/`DeviceRGB`) that `/DefaultGray` or
/// `/DefaultRGB` could remap.
fn is_device_space(doc: &Document, cs: &Object) -> bool {
    let cs = doc.resolve(cs);
    match &*cs {
        Object::Name(n) => matches!(n.as_slice(), b"DeviceGray" | b"G" | b"DeviceRGB" | b"RGB"),
        Object::Array(a) if a.len() == 1 => {
            a.first().and_then(|v| doc.resolve(v).as_name().map(<[u8]>::to_vec)).is_some_and(|n| {
                matches!(n.as_slice(), b"DeviceGray" | b"G" | b"DeviceRGB" | b"RGB")
            })
        }
        _ => false,
    }
}

/// The `/Indexed` colour space `cs`: its base space, palette bytes (bounded by [`MAX_PALETTE`])
/// and highest index.
fn indexed_space(doc: &Document, cs: &Object, defaults: bool) -> Option<(Object, Vec<u8>, usize)> {
    let cs = doc.resolve(cs);
    let a = cs.as_array()?;
    if !matches!(family(doc, a).as_deref().and_then(Object::as_name), Some(b"Indexed" | b"I")) {
        return None;
    }
    let base = a.get(1)?.clone();
    if defaults && is_device_space(doc, &base) {
        return None;
    }
    let hival = usize::try_from(doc.resolve(a.get(2)?).as_int()?).ok().filter(|h| *h <= 255)?;
    let n = components(doc, &base)?;
    // At most 256 entries of 3 components: bound both raw and decoded lengths so a compressed
    // palette bomb cannot OOM the optimizer.
    let palette = match &*doc.resolve(a.get(3)?) {
        Object::String(s) if s.bytes.len() <= MAX_PALETTE => s.bytes.clone(),
        Object::Stream(st) if st.raw.len() <= 4 * MAX_PALETTE => doc.with_direct_parms(st).decoded_within(MAX_PALETTE).ok()?,
        _ => return None,
    };
    (palette.len() >= (hival + 1).checked_mul(n)?).then_some((base, palette, hival))
}

/// Decodes a JPEG 2000 stream through `craft-image-codecs` with strict pre-allocation limits,
/// charging `budget` before pixel decoding. Returns `(samples, components, optional_icc)`.
fn jpx_decode(
    raw: &[u8],
    w: u32,
    h: u32,
    expected_n: Option<usize>,
    budget: &mut ImageBudget,
) -> Option<(Vec<u8>, usize, Option<Vec<u8>>)> {
    if w == 0 || h == 0 || u64::from(w) * u64::from(h) > MAX_PIXELS {
        return None;
    }
    // Fast header-only check: verify codestream dimensions match the PDF dictionary before paying
    // decode work or allocating pixel buffers.
    let probe = craft_image_codecs::jp2_probe::probe_jpx(raw).ok()?;
    if (probe.width, probe.height) != (w, h) {
        return None;
    }
    let est_channels = expected_n.unwrap_or(3) as u64;
    let est_samples = u64::from(w).saturating_mul(u64::from(h)).saturating_mul(est_channels);
    let cost = est_samples.saturating_mul(JPX_WORK).saturating_add(raw.len() as u64);
    if !budget.pay_pixels(cost) {
        return None;
    }
    let opts = craft_image_codecs::DecodeOptions {
        keep_orientation: true,
        limits: craft_image_codecs::Limits {
            max_width: 65_535,
            max_height: 65_535,
            max_pixels: MAX_PIXELS,
            max_alloc: MAX_JPX_ALLOC,
            ..Default::default()
        },
    };
    let img = craft_image_codecs::decode_as_with(craft_image_codecs::Format::Jp2, raw, &opts).ok()?;
    if img.width() != w || img.height() != h || img.sample_type() != craft_image_codecs::SampleType::U8 {
        return None;
    }
    let n = match img.layout() {
        craft_image_codecs::ChannelLayout::Gray => 1,
        craft_image_codecs::ChannelLayout::Rgb => 3,
        // Alpha channels (GrayA/Rgba) and CMYK are left untouched.
        _ => return None,
    };
    if expected_n.is_some_and(|en| en != n) {
        return None;
    }
    let need = usize::try_from(w).ok()?.checked_mul(usize::try_from(h).ok()?)?.checked_mul(n)?;
    let icc = img.icc.clone();
    let px = img.into_data();
    if px.len() != need {
        return None;
    }
    count_decoded(u64::from(w) * u64::from(h));
    Some((px, n, icc))
}

/// How `s` is read, or `None` when it can't be: grey and RGB in a codec PdfCraft decodes, and
/// with `extended` also JPEG 2000 and palette images.
pub(crate) fn describe(doc: &Document, s: &Stream, extended: bool, defaults: bool) -> Option<Desc> {
    let cs = s.dict.get(b"ColorSpace");
    if let Some(n) = cs.and_then(|cs| components(doc, cs)) {
        return Some(Desc { n: Some(n), kind: if extended && is_jpx(s) { Kind::Jpx } else { Kind::Plain } });
    }
    if !extended {
        return None;
    }
    match cs {
        Some(cs) => {
            let (base, palette, hival) = indexed_space(doc, cs, defaults)?;
            let bpc = usize::try_from(s.dict.int(b"BitsPerComponent")?).ok().filter(|b| matches!(b, 1 | 2 | 4 | 8))?;
            let n = components(doc, &base)?;
            Some(Desc { n: Some(n), kind: Kind::Indexed { base, palette, hival, bpc } })
        }
        // A JPEG 2000 image without /ColorSpace takes the codestream's colour space.
        None if is_jpx(s) => Some(Desc { n: None, kind: Kind::Jpx }),
        None => None,
    }
}

/// 8-bit samples of an image read as `desc` says, returning `(samples, components, optional_icc)`.
fn desc_samples(doc: &Document, s: &Stream, desc: &Desc, budget: &mut ImageBudget) -> Option<(Vec<u8>, usize, Option<Vec<u8>>)> {
    let (w, h) = (u32::try_from(s.dict.int(b"Width")?).ok()?, u32::try_from(s.dict.int(b"Height")?).ok()?);
    match &desc.kind {
        Kind::Plain => {
            let n = desc.n?;
            Some((pixels(doc, s, n, budget)?, n, None))
        }
        Kind::Jpx => jpx_decode(&s.raw, w, h, desc.n, budget),
        Kind::Indexed { palette, hival, bpc, .. } => {
            let n = desc.n?;
            if w == 0 || h == 0 || u64::from(w) * u64::from(h) > MAX_PIXELS {
                return None;
            }
            let (w_px, h_px) = (usize::try_from(w).ok()?, usize::try_from(h).ok()?);
            let row = w_px.checked_mul(*bpc)?.div_ceil(8);
            let needed = row.checked_mul(h_px)?;
            let data = budget.decode_filters(doc, s, allowance(needed, h)?).ok()?;
            if data.len() < needed {
                return None;
            }
            let mut out = Vec::new();
            out.try_reserve_exact(w_px.checked_mul(h_px)?.checked_mul(n)?).ok()?;
            let per_byte = 8 / bpc;
            let mask = (1usize << bpc) - 1;
            for y in 0..h_px {
                let start = y.checked_mul(row)?;
                let line = data.get(start..start.checked_add(row)?)?;
                for x in 0..w_px {
                    let byte = usize::from(*line.get(x / per_byte)?);
                    let shift = 8 - bpc * (x % per_byte + 1);
                    let idx = ((byte >> shift) & mask).min(*hival);
                    let p_start = idx.checked_mul(n)?;
                    out.extend_from_slice(palette.get(p_start..p_start.checked_add(n)?)?);
                }
            }
            count_decoded(u64::from(w) * u64::from(h));
            Some((out, n, None))
        }
    }
}

/// Dimensions `(nw, nh)` after optional PPI downsampling and optional longest-side `cap`.
/// Never enlarges either axis.
fn target_dimensions(w: u32, h: u32, ppi: f64, settings: &ImageSettings, cap: Option<u32>) -> (u32, u32, bool) {
    let by_ppi = settings.downsample && ppi.is_finite() && ppi > settings.above_ppi && settings.target_ppi > 0.0 && settings.target_ppi.is_finite();
    let (mut nw, mut nh) = if by_ppi {
        let k = (settings.target_ppi / ppi).min(1.0);
        (((f64::from(w) * k).round() as u32).clamp(1, w), ((f64::from(h) * k).round() as u32).clamp(1, h))
    } else {
        (w, h)
    };
    let mut capped = false;
    if let Some(m) = cap.filter(|&m| m > 0)
        && nw.max(nh) > m
    {
        let k = f64::from(m) / f64::from(nw.max(nh));
        nw = ((f64::from(nw) * k).round() as u32).clamp(1, m.min(nw));
        nh = ((f64::from(nh) * k).round() as u32).clamp(1, m.min(nh));
        capped = (nw, nh) != (w, h);
    }
    (nw, nh, capped)
}

/// One image optimized: the new image, its new soft mask, optional ICC profile to attach, and
/// what was done to it.
struct Processed {
    new: Stream,
    smask: Option<(ObjRef, Stream)>,
    icc: Option<(u8, Vec<u8>)>,
    /// Made smaller than it was by the largest-dimension limit.
    capped: bool,
    jpx: bool,
    palette: bool,
}

/// One image: resample and/or recompress per `settings`; `ppi` is its effective resolution.
/// Returns the new image and its new soft mask, if the result is smaller.
fn process(doc: &Document, s: &Stream, ppi: f64, settings: &Settings, desc: &Desc, budget: &mut ImageBudget) -> Option<Processed> {
    let d = &s.dict;
    let palette = matches!(desc.kind, Kind::Indexed { .. });
    let jpx = matches!(desc.kind, Kind::Jpx);
    // A colour-key mask names sample values, which resampling and JPEG would change. A stencil mask
    // is an image of its own, with its own resolution (ISO 32000-2 §8.9.6.3): the picture can change
    // under it and its edges stay as they are.
    let bad_decode = match &desc.kind {
        Kind::Indexed { bpc, .. } => {
            let max = f64::from((1u32 << bpc) - 1);
            d.get(b"Decode").is_some_and(|a| !is_identity_decode_range(doc, a, 1, max))
        }
        _ => match desc.n {
            Some(n) => d.get(b"Decode").is_some_and(|a| !is_identity_decode(doc, a, n)),
            None => d.contains(b"Decode"),
        },
    };
    if bad_decode
        || d.get(b"Mask").is_some_and(|m| !is_stencil(doc, m))
        || d.name(b"ImageMask").is_some()
        || matches!(d.get(b"ImageMask"), Some(Object::Bool(true)))
        || (jpx && d.int(b"SMaskInData").unwrap_or(0) != 0)
    {
        return None;
    }
    if matches!(desc.kind, Kind::Plain) && d.int(b"BitsPerComponent") != Some(8) {
        return None;
    }
    let was_dct = match desc.kind {
        Kind::Plain => is_dct(s)?,
        Kind::Jpx => true,
        // A palette image is never JPEG (its samples are indices); one stored so is left alone.
        Kind::Indexed { .. } => {
            if is_dct(s)? {
                return None;
            }
            false
        }
    };
    let (w, h) = (u32::try_from(d.int(b"Width")?).ok()?, u32::try_from(d.int(b"Height")?).ok()?);
    if w == 0 || h == 0 || (w as u64) * (h as u64) > MAX_PIXELS {
        return None;
    }
    // Check before decoding whether the image settings can do anything. When a JPX image lacks a
    // PDF /ColorSpace, check whether either gray or color settings would act on it.
    let would_act = |st: &ImageSettings| {
        let (nw, nh, _) = target_dimensions(w, h, ppi, st, settings.max_image_dimension);
        let resize = (nw, nh) != (w, h);
        let recompress = matches!(st.compression, Compression::Jpeg(_)) || (matches!(st.compression, Compression::Flate) && was_dct);
        (resize || recompress) && (resize || (w as u64) * (h as u64) >= 64 * 64)
    };
    match desc.n {
        Some(1) if !would_act(&settings.gray) => return None,
        Some(_) if !would_act(&settings.color) => return None,
        None if !would_act(&settings.gray) && !would_act(&settings.color) => return None,
        _ => {}
    }
    let (px, n, jpx_icc) = desc_samples(doc, s, desc, budget)?;
    let img_settings = if n == 1 { &settings.gray } else { &settings.color };
    let (nw, nh, capped) = target_dimensions(w, h, ppi, img_settings, settings.max_image_dimension);
    let resize = (nw, nh) != (w, h);
    let recompress = matches!(img_settings.compression, Compression::Jpeg(_)) || (matches!(img_settings.compression, Compression::Flate) && was_dct);
    if !resize && !recompress {
        return None;
    }
    // Tiny images (icons, rules) don't benefit and JPEG would blur them.
    if !resize && (w as u64) * (h as u64) < 64 * 64 {
        return None;
    }
    let px = if resize { resample(&px, n, w, h, nw, nh)? } else { px };
    // Palette samples are written in the palette's base colour space; a JPEG 2000 stream without
    // /ColorSpace keeps its embedded ICC profile (if any) or gets the matching device space.
    let mut dict = d.clone();
    let mut icc = None;
    match &desc.kind {
        Kind::Indexed { base, .. } => dict.set(b"ColorSpace".to_vec(), base.clone()),
        _ if !dict.contains(b"ColorSpace") => {
            if let Some(profile) = jpx_icc {
                icc = Some((n as u8, profile));
            } else {
                dict.set(b"ColorSpace".to_vec(), Object::name(if n == 1 { "DeviceGray" } else { "DeviceRGB" }));
            }
        }
        _ => {}
    }
    let new = image_stream(&dict, &px, n, nw, nh, img_settings.compression, was_dct)?;
    // A soft mask must keep the image's dimensions: resample it with the image (lossless).
    let mut smask = None;
    if let Some(mr) = d.reference(b"SMask") {
        let mobj = doc.get(mr);
        let Object::Stream(m) = &*mobj else { return None };
        if resize {
            if m.dict.int(b"BitsPerComponent") != Some(8) || m.dict.contains(b"Matte") || m.dict.contains(b"Decode") {
                return None;
            }
            let (mw, mh) = (u32::try_from(m.dict.int(b"Width")?).ok()?, u32::try_from(m.dict.int(b"Height")?).ok()?);
            let mpx = pixels(doc, m, 1, budget)?;
            let mpx = resample(&mpx, 1, mw, mh, nw, nh)?;
            smask = Some((mr, image_stream(&m.dict, &mpx, 1, nw, nh, Compression::Flate, false)?));
        }
    }
    let before = s.raw.len()
        + smask.as_ref().map_or(0, |(r, _)| match &*doc.get(*r) {
            Object::Stream(m) => m.raw.len(),
            _ => 0,
        });
    let icc_overhead = icc.as_ref().map_or(0, |(_, p)| p.len().saturating_add(NEW_OBJECT));
    let after = new.raw.len().saturating_add(smask.as_ref().map_or(0, |(_, m)| m.raw.len())).saturating_add(icc_overhead);
    (after < before).then_some(Processed { new, smask, icc, capped, jpx, palette })
}

/// Whether colour space `cs` has one colour component, so a 1-bit image in it has one bit per
/// pixel: grey, a separation, an indexed space or a DeviceN of one colourant. Of names, only
/// DeviceGray counts, with `/G`, its abbreviation, which readers take as grey too: another name
/// is no colour space on its own (`/Indexed` and `/CalGray` need their parameters), so it can only
/// name a resource, which might be RGB.
fn one_component(doc: &Document, cs: &Object) -> bool {
    let cs = doc.resolve(cs);
    match &*cs {
        Object::Name(n) => matches!(n.as_slice(), b"DeviceGray" | b"G"),
        Object::Array(a) => match family(doc, a).as_deref().and_then(Object::as_name) {
            Some(b"CalGray" | b"Separation" | b"Indexed" | b"I") => true,
            Some(b"ICCBased") => a.get(1).is_some_and(|icc| matches!(&*doc.resolve(icc), Object::Stream(s) if s.dict.int(b"N") == Some(1))),
            Some(b"DeviceN") => a.get(1).is_some_and(|names| doc.resolve(names).as_array().is_some_and(|n| n.len() == 1)),
            _ => false,
        },
        _ => false,
    }
}

/// What the filters before a fax image's decoder may produce, its code: at most about a byte a
/// pixel and each row's end, as redaction allows, but no more than `MAX_PIXELS` bytes for its
/// pixels (and four a row), so a large page's code can't cost a byte a pixel.
fn fax_code_allowance(w: usize, h: usize) -> Option<usize> {
    w.checked_mul(h)?.min(usize::try_from(MAX_PIXELS).ok()?).checked_add(h.checked_mul(4)?)?.checked_add(4096)
}

/// Whether `d` is an image of one bit a pixel as stored: an image mask, or one bit in one colour
/// component.
fn one_bit_as_stored(doc: &Document, d: &Dict) -> bool {
    let bits = d.int(b"BitsPerComponent");
    let mask = matches!(d.get(b"ImageMask"), Some(Object::Bool(true)));
    (mask && bits.is_none_or(|b| b == 1)) || (bits == Some(1) && d.get(b"ColorSpace").is_some_and(|cs| one_component(doc, cs)))
}

/// A pixel's samples as a 1 or a 0, or `None` for a colour that is neither.
type Pixel = fn(&[u8]) -> Option<bool>;

/// The samples of a black-and-white image, as rows of 1-bit samples each starting on a new byte,
/// with its width and height, and, when they were packed from more bits, its dictionary as a 1-bit
/// image. These count:
/// - one bit per pixel in one colour component, or an image mask, stored with no filter, with
///   general-purpose ones, or with CCITT fax or JBIG2 last ([`ImageBudget::decode`], no further
///   than its rows can need);
/// - with `pack`, and with no colour-key `/Mask` (its ranges are in the image's own values):
///   - eight-bit grey (one component, not indexed) whose every sample is 0 or 255. A decode array
///     maps 0 and 255 at eight bits as it maps 0 and 1 at one bit, so it stays;
///   - eight-bit `DeviceRGB` whose every pixel is black or white, which becomes `DeviceGray`. A
///     decode array the same for all three components becomes that one pair; another stops it.
///     Calibrated RGB and RGB with a profile are left out, as the profile could make them other
///     than black and white; so is one drawn where `/DefaultGray` or `/DefaultRGB` is or may be in
///     force (`defaults`), which would draw it otherwise as grey, and one whose soft mask has a
///     `/Matte` of three components;
///   - an indexed image of 2, 4 or 8 bits that uses only palette entries 0 and 1, which stay 0 and
///     1 at one bit, whatever their colours, so the colour space stays. A decode array other than
///     the default stops it: in index units it would mean something else at one bit.
fn one_bit(doc: &Document, s: &Stream, pack: bool, defaults: bool, budget: &mut ImageBudget) -> Option<(Vec<u8>, u32, u32, Option<Dict>)> {
    let d = &s.dict;
    // Through u32 first, as everywhere here, so the product can't overflow.
    let (w, h) = (u32::try_from(d.int(b"Width")?).ok()?, u32::try_from(d.int(b"Height")?).ok()?);
    // An image already of one bit a pixel is taken while its rows hold no more than `MAX_PIXELS`
    // bytes (`one_bit_bytes`), one packed from more bits (2, 4 or 8) up to `MAX_PIXELS` pixels, as
    // before: its samples are decoded as stored first, eight-bit RGB at three bytes a pixel.
    let as_stored = one_bit_as_stored(doc, d);
    let held = if as_stored { one_bit_bytes(u64::from(w), u64::from(h)) } else { u64::from(w) * u64::from(h) };
    if w == 0 || h == 0 || held > MAX_PIXELS {
        return None;
    }
    let (wu, hu) = (usize::try_from(w).ok()?, usize::try_from(h).ok()?);
    let stride = wu.div_ceil(8);
    let bits = d.int(b"BitsPerComponent");
    let mask = matches!(d.get(b"ImageMask"), Some(Object::Bool(true)));
    if as_stored {
        // No further than its rows can need.
        let len = stride.checked_mul(hu)?;
        let max = match s.filters().last() {
            Some((pdfcraft_filters::Filter::CcittFax, _)) => fax_code_allowance(wu, hu)?,
            // A JBIG2 page, which has to be the image's size, is `len` bytes as rows of a bit.
            _ => allowance(len, h)?,
        };
        count_decoded(u64::from(w) * u64::from(h));
        let mut data = budget.decode(doc, s, max).ok()?;
        if data.len() < len {
            return None;
        }
        data.truncate(len);
        return Some((data, w, h, None));
    }
    let colour_key = d.get(b"Mask").is_some_and(|m| doc.resolve(m).as_array().is_some());
    if !pack || mask || colour_key {
        return None;
    }
    let cs = d.get(b"ColorSpace")?;
    // The decode array's numbers, each given directly or by reference, as integers or reals; `None`
    // when it has something else.
    let decode = match d.get(b"Decode").map(|v| doc.resolve(v)).as_deref() {
        None => None,
        Some(Object::Array(v)) => Some(v.iter().map(|e| doc.resolve(e).as_f64()).collect::<Option<Vec<f64>>>()?),
        Some(_) => return None,
    };
    let mut packed = d.clone();
    packed.set(b"BitsPerComponent".to_vec(), Object::Int(1));
    // Components a pixel, bits a component, and a pixel's samples as 1 or 0.
    let (n, bpc, white): (usize, usize, Pixel) = match &*doc.resolve(cs) {
        Object::Array(a) if matches!(family(doc, a).as_deref().and_then(Object::as_name), Some(b"Indexed" | b"I")) => {
            let bpc = bits.filter(|b| matches!(b, 2 | 4 | 8))?;
            match decode.as_deref() {
                None => {}
                Some([d0, d1]) if *d0 == 0.0 && *d1 == f64::from((1u32 << bpc) - 1) => {
                    packed.remove(b"Decode");
                }
                Some(_) => return None,
            }
            (1, usize::try_from(bpc).ok()?, |v| match v {
                [0] => Some(false),
                [1] => Some(true),
                _ => None,
            })
        }
        Object::Name(name) if matches!(name.as_slice(), b"DeviceRGB" | b"RGB") && bits == Some(8) => {
            let matte = |m: &Object| matches!(&*doc.resolve(m), Object::Stream(m) if m.dict.contains(b"Matte"));
            if defaults || d.get(b"SMask").is_some_and(matte) {
                return None;
            }
            match decode.as_deref() {
                None => {}
                Some(v @ [d0, d1, ..]) if v.len() == 6 && v.chunks(2).all(|pair| pair == [*d0, *d1]) => {
                    let number = |n: f64| if n.fract() == 0.0 { Object::Int(n as i64) } else { Object::Real(n) };
                    packed.set(b"Decode".to_vec(), Object::Array(vec![number(*d0), number(*d1)]));
                }
                Some(_) => return None,
            }
            packed.set(b"ColorSpace".to_vec(), Object::name("DeviceGray"));
            (3, 8, |v| match v {
                [0, 0, 0] => Some(false),
                [255, 255, 255] => Some(true),
                _ => None,
            })
        }
        _ if bits == Some(8) && one_component(doc, cs) => (1, 8, |v| match v {
            [0] => Some(false),
            [255] => Some(true),
            _ => None,
        }),
        _ => return None,
    };
    let row_len = wu.checked_mul(n)?.checked_mul(bpc)?.div_ceil(8);
    count_decoded(u64::from(w) * u64::from(h));
    // Through its parameters given by reference too: without a PNG predictor's tag bytes taken
    // off, rows of 0 and 255 (or palette entries 0 and 1) would still pass below, each shifted.
    let samples = budget.decode_filters(doc, s, allowance(row_len.checked_mul(hu)?, h)?).ok()?;
    Some((packed_rows(&samples, row_len, wu, hu, (n, bpc, white))?, w, h, Some(packed)))
}

/// `h` rows of `w` pixels, each row `row_len` bytes of `n` samples a pixel at `bpc` bits (8, or
/// a divisor of 8 with `n` 1), as rows of 1-bit samples each starting on a new byte: 1 where
/// `white` says the pixel is white. `None` when a pixel is neither, `samples` is short, or the
/// rows have another shape: no pixels in a row, other sample sizes, or too few bytes for their
/// pixels.
fn packed_rows(samples: &[u8], row_len: usize, w: usize, h: usize, (n, bpc, white): (usize, usize, Pixel)) -> Option<Vec<u8>> {
    let stride = w.div_ceil(8);
    let shape = (n > 0 && bpc == 8) || (n == 1 && matches!(bpc, 1 | 2 | 4));
    if stride == 0 || !shape || row_len < w.checked_mul(n)?.checked_mul(bpc)?.div_ceil(8) {
        return None;
    }
    // From here no row is empty and x·n·bpc stays within one, and the output is no larger than
    // the samples it is read from.
    let samples = samples.get(..row_len.checked_mul(h)?)?;
    let mut out = vec![0u8; stride.checked_mul(h)?];
    for (row, out_row) in samples.chunks(row_len).zip(out.chunks_mut(stride)) {
        for x in 0..w {
            let on = if bpc == 8 {
                white(row.get(x * n..x * n + n)?)?
            } else {
                // Samples narrower than a byte, the first in its high bits; bpc divides 8.
                let at = x * bpc;
                white(&[(row.get(at / 8)? >> (8 - bpc - at % 8)) & ((1u8 << bpc) - 1)])?
            };
            if on {
                *out_row.get_mut(x / 8)? |= 0x80 >> (x % 8);
            }
        }
    }
    Some(out)
}

/// Whether sample 1 is the dark one of the 1-bit image `d` describes, after its decode array
/// (`[0 1]` when it has none; another must be two different numbers): black in grey is a 0, and so
/// is the painted part of an image mask. An indexed image's samples pick palette entries (its
/// decode array maps them to entries, rounded and clipped to the table, ISO 32000-2 §8.9.5.2), and
/// the palette says which is darker ([`lightness`]). `None` for anything else: separations and
/// DeviceN, whose tint transforms aren't read, other colour spaces, and two entries alike.
fn dark_is_one(doc: &Document, d: &Dict) -> Option<bool> {
    let number = |v: Option<&Object>| v.and_then(|v| doc.resolve(v).as_f64()).filter(|v| v.is_finite());
    let (d0, d1) = match d.get(b"Decode").map(|v| doc.resolve(v)).as_deref() {
        Some(Object::Array(a)) if a.len() == 2 => number(a.first()).zip(number(a.get(1)))?,
        None => (0.0, 1.0),
        _ => return None,
    };
    if d0 == d1 {
        return None;
    }
    if matches!(d.get(b"ImageMask"), Some(Object::Bool(true))) {
        return Some(d1 < d0);
    }
    // A colour key can hide the dark sample, and a tie going to it would lose a thin rule of the
    // sample that shows.
    if matches!(d.get(b"Mask").map(|m| doc.resolve(m)).as_deref(), Some(Object::Array(_))) {
        return None;
    }
    match d.get(b"ColorSpace").map(|cs| doc.resolve(cs)).as_deref() {
        Some(Object::Name(n)) if matches!(n.as_slice(), b"DeviceGray" | b"G") => Some(d1 < d0),
        Some(Object::Array(a)) if matches!(family(doc, a).as_deref().and_then(Object::as_name), Some(b"Indexed")) => {
            let hival = a.get(2).and_then(|v| match &*doc.resolve(v) {
                Object::Int(h) if (0..=255).contains(h) => Some(*h),
                _ => None,
            })?;
            // `hival` is 0 to 255, and the rounded value is clipped to it: the cast can't wrap.
            let entry = |v: f64| v.round().clamp(0.0, hival as f64) as usize;
            let (l0, l1) = (lightness(doc, a, entry(d0))?, lightness(doc, a, entry(d1))?);
            (l0 != l1).then_some(l1 < l0)
        }
        _ => None,
    }
}

/// The most bytes a palette is read to (see [`lightness`]).
const MAX_PALETTE: usize = 4096;

/// How light entry `i` of the palette of indexed colour space `a` (`[/Indexed base hival lookup]`)
/// is, from 0 (black) to 255,000 (white): its grey, or its luma (Rec. 601) over `DeviceRGB`. Only
/// those two bases count, where the palette's values are the colour: under `/DefaultGray` or
/// `/DefaultRGB` they aren't, and the caller asks for no polarity there; `None` for another base
/// (calibrated, CMYK, an ICC profile, a resource name), and for an entry the table doesn't hold.
fn lightness(doc: &Document, a: &[Object], i: usize) -> Option<u32> {
    // A device space is its name, or that name alone in an array.
    let base = doc.resolve(a.get(1)?);
    let base = match &*base {
        Object::Array(b) if b.len() == 1 => doc.resolve(b.first()?),
        _ => base,
    };
    let n = match base.as_name()? {
        b"DeviceGray" => 1,
        b"DeviceRGB" => 3,
        _ => return None,
    };
    // At most 256 entries of three components: more is no palette. Images share a table, and this
    // is read for each of them, so a large one is refused before it's copied or decoded.
    let table = match &*doc.resolve(a.get(3)?) {
        Object::String(s) if s.bytes.len() <= MAX_PALETTE => s.bytes.clone(),
        Object::Stream(s) if s.raw.len() <= 4 * MAX_PALETTE => doc.with_direct_parms(s).decoded_within(MAX_PALETTE).ok()?,
        _ => return None,
    };
    let c: Vec<u32> = table.get(i.checked_mul(n)?..i.checked_mul(n)?.checked_add(n)?)?.iter().map(|v| u32::from(*v)).collect();
    Some(match c.as_slice() {
        [v] => v * 1000,
        [r, g, b] => 299 * r + 587 * g + 114 * b,
        _ => return None,
    })
}

/// `w` × `h` 1-bit rows (each starting on a new byte) averaged down to `nw` × `nh`, no larger:
/// each new pixel takes the sample that covers more of its area, and the dark one when the two tie
/// (1 if `dark_is_one`, see [`dark_is_one`]), so a dark line half a new pixel wide stays. `None`
/// when the rows are short or the new size isn't smaller in both directions or empty. Also says
/// how many new pixels cover both samples.
#[cfg(test)]
pub(crate) fn downsample_bits(data: &[u8], w: u32, h: u32, nw: u32, nh: u32, dark_is_one: bool) -> Option<(Vec<u8>, u64)> {
    downsample_bits_checked(data, w, h, nw, nh, dark_is_one).map(|(out, mixed, _)| (out, mixed))
}

fn downsample_bits_checked(data: &[u8], w: u32, h: u32, nw: u32, nh: u32, dark_is_one: bool) -> Option<(Vec<u8>, u64, bool)> {
    if nw == 0 || nh == 0 || nw > w || nh > h {
        return None;
    }
    let (stride, nstride) = (usize::try_from(w).ok()?.div_ceil(8), usize::try_from(nw).ok()?.div_ceil(8));
    let data = data.get(..stride.checked_mul(usize::try_from(h).ok()?)?)?;
    let mut out = vec![0u8; nstride.checked_mul(usize::try_from(nh).ok()?)?];
    // In units of 1/nw of a source column, source column x spans [x·nw, (x+1)·nw) and new column i
    // spans [i·w, (i+1)·w); rows likewise with h and nh. A new pixel's area is then w·h.
    let (w, h, nw, nh) = (u64::from(w), u64::from(h), u64::from(nw), u64::from(nh));
    let overlap = |a0: u64, a1: u64, b0: u64, b1: u64| a1.min(b1).saturating_sub(a0.max(b0));
    // Per source column, the area its 1 samples cover in the new row.
    let mut ones = vec![0u64; usize::try_from(w).ok()?];
    let mut mixed = 0u64;
    let mut previous_mixed = vec![false; usize::try_from(nw).ok()?];
    let mut local_tone = false;
    for j in 0..nh {
        let mut left_mixed = false;
        let mut above_left_mixed = false;
        ones.fill(0);
        let (y0, y1) = (j * h, (j + 1) * h);
        for y in y0 / nh..y1.div_ceil(nh).min(h) {
            let weight = overlap(y0, y1, y * nh, (y + 1) * nh);
            let row = data.get(usize::try_from(y).ok()? * stride..)?;
            for (x, sum) in ones.iter_mut().enumerate() {
                if row.get(x / 8).is_some_and(|b| b & (0x80 >> (x % 8)) != 0) {
                    *sum += weight;
                }
            }
        }
        let out_row = out.get_mut(usize::try_from(j).ok()? * nstride..)?;
        for i in 0..nw {
            let (x0, x1) = (i * w, (i + 1) * w);
            let covered: u64 = (x0 / nw..x1.div_ceil(nw).min(w))
                .map(|x| overlap(x0, x1, x * nw, (x + 1) * nw) * usize::try_from(x).ok().and_then(|x| ones.get(x)).copied().unwrap_or(0))
                .sum();
            // Against what the 0 samples cover: covered is at most w·h, which can't overflow
            // (w·h < 2^64 for u32 sizes).
            let zeros = w * h - covered;
            let is_mixed = covered > 0 && zeros > 0;
            mixed += u64::from(is_mixed);
            let column = usize::try_from(i).ok()?;
            let above = *previous_mixed.get(column)?;
            local_tone |= is_mixed && left_mixed && above && above_left_mixed;
            *previous_mixed.get_mut(column)? = is_mixed;
            left_mixed = is_mixed;
            above_left_mixed = above;
            if covered > zeros || (dark_is_one && covered == zeros) {
                let i = usize::try_from(i).ok()?;
                *out_row.get_mut(i / 8)? |= 0x80 >> (i % 8);
            }
        }
    }
    Some((out, mixed, local_tone))
}

/// A black-and-white image (see [`one_bit`]) resampled and stored again per `settings`, if that is
/// smaller as stored; `ppi` is its effective resolution, and `defaults` says it is drawn where
/// `/DefaultGray` or `/DefaultRGB` is or may be in force. Also says whether it was resampled.
///
/// - **Resampled** ([`downsample_bits_checked`]) when its resolution is above `above_ppi`, to `target_ppi`,
///   if its dark sample is known ([`dark_is_one`]: grey, an image mask, or an indexed image whose
///   palette says which entry is darker, not under `defaults`), unless it has a soft mask, whose
///   own size would then have to follow, or is a halftone or a dither: most of its new pixels would
///   cover both black and white, and taking the sample that covers more would turn its tones solid
///   (a 50% screen black, a 25% one white). So would a square of four new pixels that each cover
///   both, as a small screened picture on a white page has (and ragged scanned text, which is then
///   left at its resolution too).
/// - **Stored** as CCITT Group 4 with `CcittG4`, or JBIG2 with `Jbig2`, or as 1-bit Flate when that
///   is smaller, which only a resampled image or one packed from more bits may be: a 1-bit image
///   that is only stored again becomes Group 4 or JBIG2, or stays. Group 4 alone is only decoded
///   to be resampled, and so is JBIG2 alone when Group 4 is asked for; Group 3, Group 4 inside
///   another filter, and JBIG2 otherwise are stored again like any other. With `Retain`, a resampled image keeps its kind of compression (CCITT, JBIG2, or
///   Flate), and nothing else changes: an image of more bits stays as it is, for the grey or
///   colour settings. A JBIG2 image stored again refers to no `/JBIG2Globals`; with `Jbig2`, [`share`]
///   may then have a group of them share one.
///
/// The samples keep their meaning, so the colour space, decode array and `/Mask` stay, but for
/// black-and-white RGB, which becomes grey with one decode pair, and an indexed image's default
/// decode array, which goes as the default at one bit.
///
/// Stored as JBIG2 with `Jbig2`, it comes with the 1-bit samples it was coded from, for [`share`]
/// to code again with the run's other JBIG2 images.
fn mono(
    doc: &Document,
    s: &Stream,
    ppi: f64,
    defaults: bool,
    settings: &MonoSettings,
    cap: Option<u32>,
    budget: &mut ImageBudget,
) -> Option<(Stream, bool, bool, Option<Vec<u8>>)> {
    let d = &s.dict;
    let cap = cap.filter(|&m| m > 0);
    let has_smask = d.contains(b"SMask");
    let downsample_ppi = settings.downsample
        && ppi.is_finite()
        && ppi > settings.above_ppi
        && settings.target_ppi > 0.0
        && settings.target_ppi.is_finite()
        && !has_smask;
    let header_w = d.int(b"Width").and_then(|v| u32::try_from(v).ok());
    let header_h = d.int(b"Height").and_then(|v| u32::try_from(v).ok());
    let downsample_cap = !has_smask && cap.is_some_and(|m| header_w.zip(header_h).is_some_and(|(w, h)| w.max(h) > m));
    let retain = settings.compression == MonoCompression::Retain;
    let fax = doc.fax_params(s);
    // Its kind of compression, which Retain keeps, behind any other filters.
    let ccitt = fax.is_some();
    let jbig2 = matches!(s.filters().last(), Some((pdfcraft_filters::Filter::Jbig2, _)));
    // Group 4 alone is only worth decoding to resample it, and so is JBIG2 alone when Group 4 is what
    // it would be stored as: that output is rarely smaller, and decoding an ordinary scan costs a
    // quarter of a second a page. Group 3, Group 4 behind ASCII85Decode, say, and JBIG2 stored as
    // JBIG2 (whose symbols may be smaller than its own coding) can be smaller stored again alone.
    let alone_to_g4 = s.filters().len() == 1 && settings.compression == MonoCompression::CcittG4;
    let only_to_resample = retain || (alone_to_g4 && (jbig2 || fax.is_some_and(|p| p.k < 0)));
    // What can't be averaged, whatever it holds, comes to the same `None` below, after a decode that
    // would spend the run's allowance on it.
    let too_wide = d.int(b"Width").is_some_and(|w| w > i64::from(pdfcraft_filters::MAX_CCITT_COLUMNS));
    let will_shrink_ppi = downsample_ppi && settings.target_ppi < ppi;
    if only_to_resample && ((!will_shrink_ppi && !downsample_cap) || defaults || too_wide || (jbig2 && dark_is_one(doc, d).is_none())) {
        return None;
    }
    let (data, w, h, packed) = one_bit(doc, s, !retain, defaults, budget)?;
    let packed_from_more = packed.is_some();
    let k = settings.target_ppi / ppi;
    // `downsample_bits` keeps a counter for each column: no more columns than a fax row may have,
    // so a hostile strip of 80 million can't make it 640 MB.
    let narrow = w <= pdfcraft_filters::MAX_CCITT_COLUMNS;
    // At most `w` × `h`, as k < 1: no overflow.
    let (mut nw, mut nh) = if downsample_ppi && narrow && k < 1.0 {
        (((f64::from(w) * k).round() as u32).clamp(1, w), ((f64::from(h) * k).round() as u32).clamp(1, h))
    } else {
        (w, h)
    };
    let mut capped = false;
    if !has_smask
        && narrow
        && let Some(m) = cap
        && nw.max(nh) > m
    {
        let ck = f64::from(m) / f64::from(nw.max(nh));
        nw = ((f64::from(nw) * ck).round() as u32).clamp(1, m.min(nw));
        nh = ((f64::from(nh) * ck).round() as u32).clamp(1, m.min(nh));
        capped = (nw, nh) != (w, h);
    }
    let polarity = if defaults || (nw, nh) == (w, h) { None } else { dark_is_one(doc, packed.as_ref().unwrap_or(d)) };
    let averaged = if polarity.is_some() {
        // The dark sample of the image as it ends up: packed RGB is grey, with grey's decode pair.
        let (out, mixed, local_tone) = downsample_bits_checked(&data, w, h, nw, nh, polarity?)?;
        // A halftone or dither: most new pixels cover both samples. Text covers both only along
        // its edges.
        // A dense 2x2 patch of mixed output samples can encode a local photo even when
        // white margins dominate the page. Conservatively retain the original image.
        (!local_tone && mixed.saturating_mul(2) <= u64::from(nw) * u64::from(nh)).then_some(out)
    } else {
        None
    };
    let resampled = averaged.is_some();
    let capped = capped && resampled;
    let (data, nw, nh) = match averaged {
        Some(out) => (out, nw, nh),
        None => (data, w, h),
    };
    if only_to_resample && !resampled {
        return None;
    }
    let mut dict = packed.unwrap_or_else(|| d.clone());
    for key in [&b"Filter"[..], b"DecodeParms", b"Length", b"DL"] {
        dict.remove(key);
    }
    dict.set(b"Width".to_vec(), Object::Int(i64::from(nw)));
    dict.set(b"Height".to_vec(), Object::Int(i64::from(nh)));
    let g4 = if settings.compression == MonoCompression::CcittG4 || (retain && ccitt) {
        pdfcraft_filters::encode_g4(&data, nw, nh).ok().map(|coded| {
            let mut dict = dict.clone();
            let mut parms = Dict::new();
            parms.set(b"K".to_vec(), Object::Int(-1));
            parms.set(b"Columns".to_vec(), Object::Int(i64::from(nw)));
            parms.set(b"Rows".to_vec(), Object::Int(i64::from(nh)));
            dict.set(b"Filter".to_vec(), Object::name("CCITTFaxDecode"));
            dict.set(b"DecodeParms".to_vec(), Object::Dict(parms));
            Stream::from_raw(dict, coded)
        })
    } else {
        None
    };
    let jbig = if settings.compression == MonoCompression::Jbig2 || (retain && jbig2) {
        pdfcraft_filters::encode_jbig2(&data, nw, nh).ok().map(|coded| {
            let mut dict = dict.clone();
            dict.set(b"Filter".to_vec(), Object::name("JBIG2Decode"));
            Stream::from_raw(dict, coded)
        })
    } else {
        None
    };
    let flate = ((resampled || packed_from_more) && !(retain && (ccitt || jbig2))).then(|| Stream::flate(dict, &data));
    // Smaller as stored, counting the dictionary: a tiny image can lose by Group 4's parameters.
    let best = [g4, jbig, flate].into_iter().flatten().filter_map(|c| Some((crate::stored_len(&c)?, c))).min_by_key(|(len, _)| *len)?;
    let shareable = settings.compression == MonoCompression::Jbig2 && best.1.dict.name(b"Filter") == Some(b"JBIG2Decode");
    (best.0 < crate::stored_len(s)?).then(|| (best.1, resampled, capped, shareable.then_some(data)))
}

/// The most images that share one symbol dictionary ([`share`]). Redaction stores again every
/// image that shares a redacted one's dictionary, and each image's decode reads all of it, so a
/// group keeps both to that many; most of what sharing saves comes with the first few images.
const SHARED_IMAGES: usize = 16;

/// The most bytes of 1-bit samples a group holds: a group is coded before it would pass them
/// ([`hold_in`]). An image that shares has at most [`SHARED_PIXELS`], and as its rows are whole
/// bytes, at most that many bytes, which is this: one always fits a group with nothing in it.
const SHARED_BYTES: usize = 64 << 20;

/// What the globals cost as an object of their own besides their dictionary and data: `N 0 obj`,
/// `stream`, `endstream` and `endobj`, a cross-reference entry, and an encrypted file's IV and
/// padding. A group is shared only when it saves more than that as well.
const NEW_OBJECT: usize = 96;

/// Adds `image` to `group`, coding the group (`share`, which empties it) first when the image's
/// samples would take it past `cap` bytes, and after when it has [`SHARED_IMAGES`].
fn hold_in(group: &mut Vec<Held>, image: Held, cap: usize, mut share: impl FnMut(&mut Vec<Held>)) {
    if group.iter().map(|h| h.bits.len()).fold(image.bits.len(), usize::saturating_add) > cap {
        share(group);
    }
    group.push(image);
    if group.len() == SHARED_IMAGES {
        share(group);
    }
}

/// The most pixels an image sharing a dictionary has: redaction's own limit on the images it
/// stores again (see [`shares`]).
const SHARED_PIXELS: u64 = pdfcraft_cos::MAX_REDACTED_IMAGE_PIXELS;

/// Whether an image stored as JBIG2 (its dictionary `d`) may share a dictionary: only one that
/// redaction can store again without it, an image mask or a DeviceGray image, named directly, of
/// at most [`SHARED_PIXELS`]. Redacting one image of a group stores the others so, as the
/// dictionary can hold the shapes of marks under the area, and refuses the redaction for one it
/// can't; an image of another colour space, though redaction may take it, is coded alone.
fn shares(d: &Dict) -> bool {
    let side = |key: &[u8]| d.int(key).and_then(|v| u64::try_from(v).ok());
    let within = side(b"Width").zip(side(b"Height")).is_some_and(|(w, h)| w.saturating_mul(h) <= SHARED_PIXELS);
    within && (matches!(d.get(b"ImageMask"), Some(Object::Bool(true))) || d.name(b"ColorSpace") == Some(b"DeviceGray"))
}

/// An image the run stored as JBIG2, held to be stored again sharing a dictionary ([`share`]): its
/// 1-bit samples, `width` × `height`.
struct Held {
    image: ObjRef,
    bits: Vec<u8>,
    width: u32,
    height: u32,
}

/// Stores the images of `group`, each JBIG2 already, again sharing one symbol dictionary in a
/// `/JBIG2Globals` stream ([`pdfcraft_filters::encode_jbig2_shared`]): those that come out smaller
/// that way, if together they save more than the globals take. The others stay as they are, and
/// so do all of them when that saves nothing. `report` counts the bytes as they end up, the globals
/// included.
fn share(doc: &mut Document, group: &mut Vec<Held>, report: &mut Report) {
    let held = std::mem::take(group);
    if held.len() < 2 {
        return;
    }
    let images: Vec<(&[u8], u32, u32)> = held.iter().map(|h| (&h.bits[..], h.width, h.height)).collect();
    let Ok(Some(shared)) = pdfcraft_filters::encode_jbig2_shared(&images) else { return };
    let with_globals = |s: &Stream, coded: Vec<u8>, globals: ObjRef| {
        let mut dict = s.dict.clone();
        let mut parms = Dict::new();
        parms.set(b"JBIG2Globals".to_vec(), Object::Ref(globals));
        dict.set(b"DecodeParms".to_vec(), Object::Dict(parms));
        Stream::from_raw(dict, coded)
    };
    // Weighed naming the globals with the longest reference there is: the real one is no longer.
    let longest = ObjRef { num: u32::MAX, generation: u16::MAX };
    let (mut chosen, mut saved) = (Vec::new(), 0usize);
    for (h, coded) in held.iter().zip(shared.images) {
        let Some(coded) = coded else { continue };
        let object = doc.get(h.image);
        let Object::Stream(alone) = &*object else { continue };
        let shorter = crate::stored_len(alone).zip(crate::stored_len(&with_globals(alone, coded.clone(), longest))).filter(|(a, b)| b < a);
        if let Some((before, after)) = shorter {
            saved = saved.saturating_add(before - after);
            chosen.push((h.image, coded));
        }
    }
    let globals = Stream::from_raw(Dict::new(), shared.globals);
    if chosen.is_empty() || crate::stored_len(&globals).is_none_or(|takes| saved <= takes.saturating_add(NEW_OBJECT)) {
        return;
    }
    report.image_bytes_after = report.image_bytes_after.saturating_add(globals.raw.len());
    let globals = doc.add(Object::Stream(globals));
    for (image, coded) in chosen {
        let object = doc.get(image);
        let Object::Stream(alone) = &*object else { continue };
        report.image_bytes_after = report.image_bytes_after.saturating_sub(alone.raw.len()).saturating_add(coded.len());
        let new = with_globals(alone, coded, globals);
        doc.set(image, Object::Stream(new));
    }
}

/// One pass over the document's images, within `budget`. An image past it stays as it is, and is
/// counted in the report.
pub(crate) fn run(
    doc: &mut Document,
    pages: &[ObjRef],
    settings: &Settings,
    report: &mut Report,
    progress: &mut dyn FnMut(Stage) -> bool,
    budget: &mut ImageBudget,
) -> Result<(), OptimizeError> {
    let (ppi, mut defaults, read) = walk_pages(doc, pages, false, &mut |done| progress(Stage::Reading { done, total: pages.len() }))?;
    // Black-and-white RGB becomes grey, which default colour spaces would draw otherwise, and an
    // indexed image's palette says which of its samples a resampled one keeps, which they may
    // change: one used where the walk didn't look may be drawn so.
    let packs = settings.mono.compression != MonoCompression::Retain;
    let checked: HashSet<u32> = ppi
        .keys()
        .filter(|r| (packs && device_rgb(doc, **r)) || ((settings.mono.downsample || settings.extended_formats) && indexed(doc, **r)))
        .map(|r| r.num)
        .collect();
    defaults.extend(used_elsewhere(doc, &checked, &read));
    // Soft masks are processed with their image, not on their own.
    let masks: HashSet<ObjRef> = ppi
        .keys()
        .filter_map(|r| match &*doc.get(*r) {
            Object::Stream(s) => s.dict.reference(b"SMask"),
            _ => None,
        })
        .collect();
    let mut refs: Vec<(ObjRef, f64)> = ppi.into_iter().filter(|(r, _)| !masks.contains(r)).map(|(r, image)| (r, image.ppi)).collect();
    refs.sort_by_key(|(r, _)| (r.num, r.generation));
    // Then the pictures' masks of one bit a sample, each once ([`decide_mask`]).
    let mask_refs = picture_masks(doc, &refs);
    let total = refs.len() + mask_refs.len();
    // By number: a repaired object answers to two generations.
    let mut smask_uses: HashMap<u32, usize> = HashMap::new();
    for (r, _) in &refs {
        if let Some(m) = smask_of(doc, *r) {
            *smask_uses.entry(m.num).or_default() += 1;
        }
    }
    let holds = settings.mono.compression == MonoCompression::Jbig2;
    let threads = threads_for_items(doc, &refs, settings);
    let mut out = Out { doc, report, budget, jbig2: false, group: Vec::new() };
    let pictures = Items { items: &refs, threads, first: 0, total };
    work_through(
        &mut out,
        &pictures,
        &|doc, rest| batch_len(doc, rest, &smask_uses, holds),
        &|doc, r, ppi, budget| decide(doc, r, ppi, defaults.contains(&r.num), settings, budget),
        progress,
    )?;
    share(out.doc, &mut out.group, out.report);
    let threads = threads_for_items(out.doc, &mask_refs, settings);
    let masks = Items { items: &mask_refs, threads, first: refs.len(), total };
    // Each mask is an object of its own (by number), which only its own decision changes.
    work_through(
        &mut out,
        &masks,
        &|_, rest| rest.len().min(PICTURES_AT_ONCE),
        &|doc, r, _, budget| decide_mask(doc, r, settings, budget),
        progress,
    )?;
    if !progress(Stage::Images { done: total, total }) {
        return Err(OptimizeError::Cancelled);
    }
    if out.jbig2 {
        at_least_pdf_1_4(out.doc)?;
    }
    Ok(())
}

/// What the image pass changes and counts as it goes: the document, the report, the run's
/// allowance, whether it stored an image as JBIG2, and the JBIG2 images held to share a dictionary
/// ([`share`]).
struct Out<'a> {
    doc: &'a mut Document,
    report: &'a mut Report,
    budget: &'a mut ImageBudget,
    jbig2: bool,
    group: Vec<Held>,
}

/// Images the pass works through, each with its effective resolution, on up to `threads` threads;
/// for progress, the first of them is number `first` of the pass's `total`.
struct Items<'a> {
    items: &'a [(ObjRef, f64)],
    threads: usize,
    first: usize,
    total: usize,
}

/// How many of `items` to work on at once: one below [`MIN_FOR_THREADS`], else as many as the
/// workers, and as [`PICTURE_MEMORY`] holds of the largest.
fn threads_for_items(doc: &Document, items: &[(ObjRef, f64)], settings: &Settings) -> usize {
    // Too few to be worth the threads, which keeps a small file's progress in step too.
    if items.len() < MIN_FOR_THREADS {
        return 1;
    }
    let largest = items.iter().filter_map(|(r, _)| picture_pixels(doc, *r)).max().unwrap_or(0);
    threads_for(crate::pool::workers(settings.workers), largest)
}

/// How [`work_through`] works out what's to become of an image, at its effective resolution, within
/// an allowance; threads share it.
type Decide<'a> = dyn Fn(&Document, ObjRef, f64, &mut ImageBudget) -> Decision + Sync + 'a;

/// How many of the images left, from the first, [`work_through`] may work out beside each other.
type Batch<'a> = dyn Fn(&Document, &[(ObjRef, f64)]) -> usize + 'a;

/// Works out what's to become of each of `items` by `decide`, and does it, in their order: a batch
/// of them beside each other where `batch` says they can be, one at a time otherwise.
fn work_through(
    out: &mut Out<'_>,
    items: &Items<'_>,
    batch: &Batch<'_>,
    decide: &Decide<'_>,
    progress: &mut dyn FnMut(Stage) -> bool,
) -> Result<(), OptimizeError> {
    let (threads, total) = (items.threads, items.total);
    let mut done = 0;
    while let Some(rest) = items.items.get(done..).filter(|rest| !rest.is_empty()) {
        let at = items.first.saturating_add(done);
        let run = if threads > 1 { batch(out.doc, rest) } else { 0 };
        let Some(batch) = rest.get(..run).filter(|batch| batch.len() > 1) else {
            if !progress(Stage::Images { done: at, total }) {
                return Err(OptimizeError::Cancelled);
            }
            if let Some((r, ppi)) = rest.first() {
                let decision = decide(out.doc, *r, *ppi, out.budget);
                apply(out.doc, decision, out.report, &mut out.jbig2, &mut out.group);
            }
            done += 1;
            continue;
        };
        // Each thread works within what's left now, and pays for what it used in the document's
        // order below: a picture the order can't pay for is done again as if there were no threads,
        // so the same pictures are refused with any number of them. Once more than what's left has
        // been used, no more are started.
        let allowed = out.budget.work_left();
        let used = AtomicU64::new(0);
        let tried = {
            let doc = &*out.doc;
            crate::pool::map(
                batch,
                threads,
                |(r, ppi)| {
                    if used.load(Ordering::Relaxed) >= allowed {
                        return None;
                    }
                    let mut own = ImageBudget::with_work(allowed);
                    let decision = decide(doc, *r, *ppi, &mut own);
                    let cost = allowed.saturating_sub(own.work_left());
                    used.fetch_add(cost, Ordering::Relaxed);
                    (own.refused() == 0).then_some((decision, cost))
                },
                &mut |finished| progress(Stage::Images { done: at.saturating_add(finished), total }),
            )?
        };
        for ((r, ppi), tried) in batch.iter().zip(tried) {
            let decision = match tried.flatten() {
                Some((decision, cost)) if cost <= out.budget.work_left() => {
                    out.budget.charge(cost);
                    decision
                }
                _ => decide(out.doc, *r, *ppi, out.budget),
            };
            apply(out.doc, decision, out.report, &mut out.jbig2, &mut out.group);
        }
        done += batch.len();
    }
    Ok(())
}

/// The masks of `pictures` the pass stores again after them, each once (by number): their soft
/// masks and their stencil masks, unless one is drawn as a picture of its own, and so is one of
/// them. A colour-key `/Mask` is an array, not an image. Their resolution isn't measured.
fn picture_masks(doc: &Document, pictures: &[(ObjRef, f64)]) -> Vec<(ObjRef, f64)> {
    let drawn: HashSet<u32> = pictures.iter().map(|(r, _)| r.num).collect();
    let mut seen = HashSet::new();
    let mut masks = Vec::new();
    for (r, _) in pictures {
        let object = doc.get(*r);
        let Object::Stream(s) = &*object else { continue };
        for key in [&b"SMask"[..], b"Mask"] {
            if let Some(m) = s.dict.reference(key)
                && !drawn.contains(&m.num)
                && seen.insert(m.num)
            {
                masks.push((m, f64::NAN));
            }
        }
    }
    masks.sort_by_key(|(r, _)| (r.num, r.generation));
    masks
}

/// Work out what's to become of mask `r` of a picture, changing nothing yet: stored again as the
/// monochrome settings ask ([`mono`]), at its size, when it has one bit a sample (a stencil mask,
/// or a soft mask of one bit) and that is smaller. The bits stay as they are, so it masks as it did.
/// It isn't resampled: its resolution isn't measured, and its edges are the picture's. A soft mask
/// of more bits is left to be resampled with its picture ([`process`]), which wants it at eight. It
/// shares no JBIG2 dictionary: those are for images named directly, which redaction can store again.
fn decide_mask(doc: &Document, r: ObjRef, settings: &Settings, budget: &mut ImageBudget) -> Decision {
    let obj = doc.get(r);
    let Object::Stream(s) = &*obj else { return Decision::NotAnImage };
    let stencil = matches!(s.dict.get(b"ImageMask"), Some(Object::Bool(true)));
    if !stencil && s.dict.int(b"BitsPerComponent") != Some(1) {
        return Decision::NotAnImage;
    }
    let refused = budget.refused();
    // Its resolution unmeasured, it isn't resampled. As where a default colour space is in force:
    // at one bit a sample that changes nothing, and nothing is packed.
    match mono(doc, s, f64::NAN, true, &settings.mono, None, budget) {
        Some((new, _, _, _)) => Decision::Replace {
            image: r,
            before: s.raw.len(),
            new,
            resampled: false,
            smask: None,
            icc: None,
            bits: None,
            capped: false,
            jpx: false,
            palette: false,
        },
        None => Decision::Stays { refused: budget.refused() > refused },
    }
}

/// A picture's soft mask, if it names one.
fn smask_of(doc: &Document, r: ObjRef) -> Option<ObjRef> {
    match &*doc.get(r) {
        Object::Stream(s) => s.dict.reference(b"SMask"),
        _ => None,
    }
}

/// How many of `rest`, from the first, can be worked out beside each other.
fn batch_len(doc: &Document, rest: &[(ObjRef, f64)], smask_uses: &HashMap<u32, usize>, holds_samples: bool) -> usize {
    // One object under two generations: the second must see what the first left. Under one of them
    // it can be a picture, and under the other another's soft mask.
    let mut numbers = HashSet::new();
    let mut samples = 0usize;
    rest.iter()
        .take(PICTURES_AT_ONCE)
        .take_while(|(r, _)| {
            // Results wait for the end of the batch, samples kept to share a dictionary with them.
            samples = samples.saturating_add(if holds_samples { held_samples(doc, *r) } else { 0 });
            // A soft mask two pictures share is changed by the first of them, and the second must
            // see that, so they don't run beside others.
            samples <= SHARED_BYTES
                && !smask_uses.contains_key(&r.num)
                && numbers.insert(r.num)
                && smask_of(doc, *r).is_none_or(|m| smask_uses.get(&m.num) == Some(&1))
        })
        .count()
}

/// The most bytes of 1-bit samples picture `r` could keep to share a dictionary: whole bytes a row.
fn held_samples(doc: &Document, r: ObjRef) -> usize {
    let object = doc.get(r);
    let Object::Stream(s) = &*object else { return 0 };
    let side = |key: &[u8]| s.dict.int(key).and_then(|v| u64::try_from(v).ok());
    let Some((w, h)) = side(b"Width").zip(side(b"Height")) else { return 0 };
    if w.saturating_mul(h) > SHARED_PIXELS {
        return 0;
    }
    usize::try_from(w.div_ceil(8).saturating_mul(h)).unwrap_or(usize::MAX)
}

/// Below this many pictures, one thread does them.
const MIN_FOR_THREADS: usize = 16;

/// How many pictures run beside each other before what they used is paid for.
const PICTURES_AT_ONCE: usize = 32;

/// What the pictures being worked out may hold in memory together.
const PICTURE_MEMORY: u64 = 1 << 30;

/// What a picture holds while it is worked out, for each pixel: decoded, and resampled or encoded.
const PICTURE_BYTES_PER_PIXEL: u64 = 8;

/// A picture's pixels, if it is small enough to be decoded at all. One of one bit a pixel as
/// stored is taken while the bytes its rows hold ([`one_bit_bytes`]) are no more than
/// `MAX_PIXELS`, and counts as those and one more a row: decoding allows each row's end a few
/// bytes besides its samples ([`allowance`], [`fax_code_allowance`]), which for an image a few
/// samples wide is as much again as its samples.
fn picture_pixels(doc: &Document, r: ObjRef) -> Option<u64> {
    let object = doc.get(r);
    let Object::Stream(s) = &*object else { return None };
    let (w, h) = (u64::try_from(s.dict.int(b"Width")?).ok()?, u64::try_from(s.dict.int(b"Height")?).ok()?);
    if one_bit_as_stored(doc, &s.dict) {
        let bytes = one_bit_bytes(w, h);
        return (bytes <= MAX_PIXELS).then(|| bytes.saturating_add(h));
    }
    let pixels = w.checked_mul(h)?;
    (pixels <= MAX_PIXELS).then_some(pixels)
}

/// How many pictures of `largest` pixels to work on at once: `workers`, or as many as
/// [`PICTURE_MEMORY`] holds, and at least one.
fn threads_for(workers: usize, largest: u64) -> usize {
    let fit = PICTURE_MEMORY / largest.saturating_mul(PICTURE_BYTES_PER_PIXEL).max(1);
    workers.min(usize::try_from(fit).unwrap_or(usize::MAX)).max(1)
}

/// What's to become of one picture.
enum Decision {
    /// Not an image stream after all, or a picture's mask the pass doesn't store again.
    NotAnImage,
    /// An image that stays as it is, `refused` if the allowance couldn't pay for it.
    Stays { refused: bool },
    Replace {
        image: ObjRef,
        before: usize,
        new: Stream,
        resampled: bool,
        smask: Option<(ObjRef, Stream)>,
        /// Optional embedded ICC profile `(channels, bytes)` to install as `/ICCBased`.
        icc: Option<(u8, Vec<u8>)>,
        /// Its 1-bit samples, if it may share a JBIG2 dictionary ([`share`]).
        bits: Option<Vec<u8>>,
        capped: bool,
        jpx: bool,
        palette: bool,
    },
}

/// Do what was decided for one picture, and count it.
fn apply(doc: &mut Document, decision: Decision, report: &mut Report, jbig2: &mut bool, group: &mut Vec<Held>) {
    let (image, before, mut new, resampled, smask, icc, bits, capped, jpx, palette) = match decision {
        Decision::NotAnImage => return,
        Decision::Stays { refused } => {
            report.images += 1;
            report.images_refused += usize::from(refused);
            return;
        }
        Decision::Replace { image, before, new, resampled, smask, icc, bits, capped, jpx, palette } => {
            (image, before, new, resampled, smask, icc, bits, capped, jpx, palette)
        }
    };
    report.images += 1;
    *jbig2 |= new.dict.name(b"Filter") == Some(b"JBIG2Decode");
    report.image_bytes_before += before;
    report.image_bytes_after += new.raw.len();
    if resampled {
        report.images_resampled += 1;
    } else {
        report.images_recompressed += 1;
    }
    report.images_capped += usize::from(capped);
    report.jpx_images += usize::from(jpx);
    report.palette_images += usize::from(palette);
    if let Some((n, profile)) = icc {
        let mut icc_dict = Dict::new();
        icc_dict.set(b"N".to_vec(), Object::Int(i64::from(n)));
        let icc_ref = doc.add(Object::Stream(Stream::flate(icc_dict, &profile)));
        new.dict.set(b"ColorSpace".to_vec(), Object::Array(vec![Object::name("ICCBased"), Object::Ref(icc_ref)]));
    }
    let side = |key: &[u8]| new.dict.int(key).and_then(|v| u32::try_from(v).ok());
    let held = bits.zip(side(b"Width")).zip(side(b"Height"));
    doc.set(image, Object::Stream(new));
    if let Some((mr, m)) = smask {
        doc.set(mr, Object::Stream(m));
    }
    // A JBIG2 image waits for `share`, which codes the group once it is full.
    if let Some(((bits, width), height)) = held {
        hold_in(group, Held { image, bits, width, height }, SHARED_BYTES, |group| share(doc, group, report));
    }
}

/// Work out what's to become of picture `r`, changing nothing yet.
fn decide(doc: &Document, r: ObjRef, ppi: f64, defaults: bool, settings: &Settings, budget: &mut ImageBudget) -> Decision {
    let obj = doc.get(r);
    let Object::Stream(s) = &*obj else { return Decision::NotAnImage };
    let refused = budget.refused();
    // Packed from more bits a sample, it is lossless at one bit, but the grey or colour
    // settings can make it smaller still (below).
    let packed_from_more = s.dict.int(b"BitsPerComponent").is_some_and(|b| b > 1);
    let (packed, mono_out) = match mono(doc, s, ppi, defaults, &settings.mono, settings.max_image_dimension, budget) {
        Some(m) if packed_from_more => (Some(m), None),
        m => (None, m),
    };
    if let Some((new, resampled, capped, bits)) = mono_out {
        let bits = bits.filter(|_| shares(&new.dict));
        return Decision::Replace {
            image: r,
            before: s.raw.len(),
            new,
            resampled,
            smask: None,
            icc: None,
            bits,
            capped,
            jpx: false,
            palette: false,
        };
    }
    let processed = describe(doc, s, settings.extended_formats, defaults).and_then(|desc| process(doc, s, ppi, settings, &desc, budget));
    // A dithered scan, say, downsampled and JPEG-compressed: the smaller wins, counting a soft
    // mask resampled with it. If a dimension cap was requested and the packed candidate stayed
    // larger than the cap (for example a halftone mono refused to average), prefer the capped
    // color/gray candidate.
    let smask_len = |smask: Option<&(ObjRef, Stream)>| match smask {
        Some((_, m)) => Some(m.raw.len()),
        None => s.dict.reference(b"SMask").map(|m| match &*doc.get(m) {
            Object::Stream(m) => m.raw.len(),
            _ => 0,
        }),
    };
    let total = |new: &Stream, smask: Option<&(ObjRef, Stream)>| Some(crate::stored_len(new)?.saturating_add(smask_len(smask).unwrap_or(0)));
    let cap = settings.max_image_dimension.filter(|&m| m > 0);
    let within_cap = |st: &Stream| {
        cap.is_none_or(|m| {
            let w = st.dict.int(b"Width").and_then(|v| u32::try_from(v).ok()).unwrap_or(0);
            let h = st.dict.int(b"Height").and_then(|v| u32::try_from(v).ok()).unwrap_or(0);
            w.max(h) <= m
        })
    };
    let packed_wins = packed.as_ref().is_some_and(|(packed_stream, _, _, _)| {
        processed.as_ref().is_none_or(|proc| {
            (within_cap(packed_stream) || !within_cap(&proc.new))
                && total(packed_stream, None).zip(total(&proc.new, proc.smask.as_ref())).is_some_and(|(a, b)| a <= b)
        })
    });
    if let Some((new, resampled, capped, bits)) = packed.filter(|_| packed_wins) {
        let bits = bits.filter(|_| shares(&new.dict));
        return Decision::Replace {
            image: r,
            before: s.raw.len(),
            new,
            resampled,
            smask: None,
            icc: None,
            bits,
            capped,
            jpx: false,
            palette: false,
        };
    }
    let Some(Processed { new, smask, icc, capped, jpx, palette }) = processed else {
        // Read to be packed and again to be resampled, it is still one image, and it stayed.
        return Decision::Stays { refused: budget.refused() > refused };
    };
    let resampled = new.dict.int(b"Width") != s.dict.int(b"Width") || new.dict.int(b"Height") != s.dict.int(b"Height");
    Decision::Replace { image: r, before: s.raw.len(), new, resampled, smask, icc, bits: None, capped, jpx, palette }
}

/// JBIG2Decode is PDF 1.4: a document whose header says less, and whose catalog doesn't say 1.4
/// or more already (directly or by reference), gets `/Version /1.4` in its catalog (ISO 32000-2
/// §7.7.2). A full save with object streams writes a 1.5 header anyway.
fn at_least_pdf_1_4(doc: &mut Document) -> Result<(), OptimizeError> {
    let below = |v: &[u8]| v.len() < 3 || v < &b"1.4"[..];
    let Some(root) = doc.root() else { return Ok(()) };
    let version = doc.get(root).as_dict().and_then(|c| c.get(b"Version").cloned());
    let catalog = version.and_then(|v| doc.resolve(&v).as_name().map(<[u8]>::to_vec));
    if below(doc.version().as_bytes()) && catalog.as_deref().is_none_or(below) {
        doc.update_dict(root, |c| c.set(b"Version".to_vec(), Object::name("1.4")))?;
    }
    Ok(())
}

/// The space a picture is re-encoded in by [`recolour_image`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageTarget {
    Gray,
    Rgb,
    Cmyk,
}

/// Re-encode an 8-bit gray or RGB picture (Flate or JPEG, no mask, no decode array) in
/// `target`: gray and RGB pictures keep their compression (JPEG stays JPEG, compressed a second
/// time at quality 80, so with some loss), CMYK is written lossless. A soft mask stays as it is,
/// and so does a picture whose soft mask has a `/Matte`, which is a colour in the picture's own
/// space. `None` when the picture is not one this handles, or already in the target space.
pub fn recolour_image(doc: &Document, s: &Stream, target: ImageTarget) -> Option<Stream> {
    let d = &s.dict;
    if d.contains(b"Mask") || matches!(d.get(b"ImageMask"), Some(Object::Bool(true))) || d.int(b"BitsPerComponent") != Some(8) {
        return None;
    }
    if d.get(b"SMask").is_some_and(|m| matches!(&*doc.resolve(m), Object::Stream(m) if m.dict.contains(b"Matte"))) {
        return None;
    }
    if d.get(b"Decode").is_some_and(|a| !is_identity_decode(doc, a, 3)) && d.get(b"Decode").is_some_and(|a| !is_identity_decode(doc, a, 1)) {
        return None;
    }
    let n = components(doc, d.get(b"ColorSpace")?)?;
    let want = match target {
        ImageTarget::Gray => 1,
        ImageTarget::Rgb => 3,
        ImageTarget::Cmyk => 4,
    };
    if n == want {
        return None;
    }
    let (w, h) = (d.int(b"Width")? as u32, d.int(b"Height")? as u32);
    // One picture a call: `pixels` itself refuses one past MAX_PIXELS, so no shared allowance is kept here.
    let px = pixels(doc, s, n, &mut ImageBudget::with_work(u64::MAX))?;
    let was_dct = is_dct(s)?;
    let out: Vec<u8> = match (n, target) {
        (3, ImageTarget::Gray) => {
            px.as_chunks::<3>().0.iter().map(|p| ((299 * p[0] as u32 + 587 * p[1] as u32 + 114 * p[2] as u32) / 1000) as u8).collect()
        }
        (1, ImageTarget::Rgb) => px.iter().flat_map(|g| [*g, *g, *g]).collect(),
        (1, ImageTarget::Cmyk) => px.iter().flat_map(|g| [0, 0, 0, 255 - *g]).collect(),
        (3, ImageTarget::Cmyk) => px
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|p| {
                let k = 255 - p.iter().copied().max().unwrap_or(0) as u32;
                if k >= 255 {
                    return [0u8, 0, 0, 255];
                }
                let f = |v: u8| (((255 - v as u32 - k) * 255) / (255 - k)).min(255) as u8;
                [f(p[0]), f(p[1]), f(p[2]), k as u8]
            })
            .collect(),
        _ => return None,
    };
    let mut dict = d.clone();
    dict.set(
        b"ColorSpace".to_vec(),
        Object::name(match target {
            ImageTarget::Gray => "DeviceGray",
            ImageTarget::Rgb => "DeviceRGB",
            ImageTarget::Cmyk => "DeviceCMYK",
        }),
    );
    let compression = if want == 4 { Compression::Flate } else { Compression::Retain };
    image_stream(&dict, &out, want, w, h, compression, was_dct)
}

#[cfg(test)]
mod dimension_tests {
    use super::*;

    /// A group is coded before an image's samples would take it past its limit, and once it has
    /// [`SHARED_IMAGES`]: with room for 10 bytes, images of 4 go two to a group, never three, and
    /// with room for 8, two of 4 fill one exactly; one of exactly the limit joins a group with
    /// nothing in it.
    #[test]
    fn a_group_is_coded_before_its_samples_would_pass_the_limit() {
        let held = |bytes: usize| Held { image: ObjRef { num: 1, generation: 0 }, bits: vec![0; bytes], width: 8, height: 8 };
        let mut coded: Vec<Vec<usize>> = Vec::new();
        let mut group = Vec::new();
        let mut code = |g: &mut Vec<Held>| coded.push(std::mem::take(g).iter().map(|h| h.bits.len()).collect());
        for _ in 0..5 {
            hold_in(&mut group, held(4), 10, &mut code);
        }
        hold_in(&mut group, held(10), 10, &mut code);
        assert_eq!(coded, [vec![4, 4], vec![4, 4], vec![4]]);
        assert_eq!(group.iter().map(|h| h.bits.len()).collect::<Vec<_>>(), [10]);
        // Exactly the limit is within it: with room for 8, two images of 4 stay together.
        let (mut count, mut group) = (0, Vec::new());
        let mut code = |g: &mut Vec<Held>| count += std::mem::take(g).len();
        hold_in(&mut group, held(4), 8, &mut code);
        hold_in(&mut group, held(4), 8, &mut code);
        assert_eq!((count, group.len()), (0, 2));
        let (mut count, mut group) = (0, Vec::new());
        for _ in 0..SHARED_IMAGES {
            hold_in(&mut group, held(1), usize::MAX, |g| count += std::mem::take(g).len());
        }
        assert_eq!((count, group.len()), (SHARED_IMAGES, 0), "coded on the 16th");
    }

    #[test]
    fn a_batch_holds_no_more_samples_than_a_group_may() {
        let mut doc = Document::new_empty();
        let mut add = |width: i64, height: i64| {
            let mut d = Dict::new();
            d.set(b"Width".to_vec(), Object::Int(width));
            d.set(b"Height".to_vec(), Object::Int(height));
            (doc.add(Object::Stream(Stream::from_raw(d, Vec::new()))), 72.0)
        };
        // Eight megabytes of samples each, and one byte a pixel when one pixel wide.
        let large: Vec<_> = (0..12).map(|_| add(8192, 8192)).collect();
        let thin: Vec<_> = (0..8).map(|_| add(1, 32 << 20)).collect();
        let small: Vec<_> = (0..40).map(|_| add(100, 100)).collect();
        // Past what may share a dictionary, so never held.
        let huge: Vec<_> = (0..12).map(|_| add(16384, 16384)).collect();
        let none = HashMap::new();
        assert_eq!(batch_len(&doc, &large, &none, true), 8);
        assert_eq!(batch_len(&doc, &thin, &none, true), 2);
        assert_eq!(batch_len(&doc, &small, &none, true), PICTURES_AT_ONCE);
        assert_eq!(batch_len(&doc, &huge, &none, true), huge.len());
        assert_eq!(batch_len(&doc, &large, &none, false), large.len(), "nothing is held but for JBIG2");
    }

    #[test]
    fn threads_are_limited_by_the_memory_of_the_largest_picture() {
        assert_eq!(threads_for(8, 1_000_000), 8);
        assert_eq!(threads_for(8, 40_000_000), 3);
        assert_eq!(threads_for(8, MAX_PIXELS), 1);
        assert_eq!(threads_for(8, 0), 8);
    }

    /// A one-bit image counts as the bytes its rows hold and one more a row when planning how many
    /// pictures run at once, while those it holds are up to `MAX_PIXELS`: about an eighth of its
    /// pixels when wide, two bytes a row when a few samples wide. One of eight bits counts whole,
    /// up to `MAX_PIXELS`.
    #[test]
    fn a_one_bit_picture_counts_as_the_bytes_of_its_rows() {
        let mut doc = Document::new_empty();
        let mut add = |w: i64, h: i64, bits: i64| {
            let mut dict = Dict::new();
            dict.set(b"Width".to_vec(), Object::Int(w));
            dict.set(b"Height".to_vec(), Object::Int(h));
            dict.set(b"BitsPerComponent".to_vec(), Object::Int(bits));
            dict.set(b"ColorSpace".to_vec(), Object::name("DeviceGray"));
            doc.add(Object::Stream(Stream::from_raw(dict, Vec::new())))
        };
        let (one_bit, past_one_bit, eight_bit) = (add(20_000, 32_000, 1), add(20_000, 32_001, 1), add(10_000, 8_001, 8));
        let (strip, past_strip, narrow) = (add(1, 80_000_000, 1), add(1, 80_000_001, 1), add(8, 10_000_000, 1));
        assert_eq!(picture_pixels(&doc, one_bit), Some(80_000_000 + 32_000));
        assert_eq!(picture_pixels(&doc, past_one_bit), None);
        assert_eq!(picture_pixels(&doc, strip), Some(160_000_000), "a byte a row, and one more");
        assert_eq!(picture_pixels(&doc, past_strip), None);
        assert_eq!(picture_pixels(&doc, narrow), Some(20_000_000));
        assert_eq!(threads_for(8, 20_000_000), 6);
        assert_eq!(threads_for(8, 160_000_000), 1);
        assert_eq!(picture_pixels(&doc, eight_bit), None);
        assert_eq!(threads_for(8, 80_000_000), 1);
    }

    /// A fax image's code may take about a byte a pixel and its rows' ends, but no more than
    /// `MAX_PIXELS` bytes for its pixels however large the page, and four a row.
    #[test]
    fn a_fax_images_code_is_allowed_80_million_bytes_and_four_a_row() {
        assert_eq!(fax_code_allowance(1_000, 1_000), Some(1_000_000 + 4_000 + 4_096));
        assert_eq!(fax_code_allowance(20_000, 32_000), Some(80_000_000 + 128_000 + 4_096));
        assert_eq!(fax_code_allowance(1, 80_000_000), Some(80_000_000 + 320_000_000 + 4_096));
    }

    /// The monochrome step decodes an image already of one bit a pixel while its rows hold no more
    /// than `MAX_PIXELS` bytes, and one it would pack from eight bits up to `MAX_PIXELS` pixels.
    /// Past those, nothing is decoded.
    #[test]
    fn one_bit_images_are_decoded_up_to_their_own_limit() {
        let image = |w: i64, h: i64, bits: i64| {
            let mut dict = Dict::new();
            dict.set(b"Width".to_vec(), Object::Int(w));
            dict.set(b"Height".to_vec(), Object::Int(h));
            dict.set(b"BitsPerComponent".to_vec(), Object::Int(bits));
            dict.set(b"ColorSpace".to_vec(), Object::name("DeviceGray"));
            Stream::from_raw(dict, Vec::new())
        };
        let decoded = |s: &Stream| {
            DECODED_PIXELS.with(|c| c.set(0));
            one_bit(&Document::new_empty(), s, true, false, &mut ImageBudget::with_work(u64::MAX));
            DECODED_PIXELS.with(|c| c.get())
        };
        assert_eq!(decoded(&image(20_000, 32_000, 1)), 640_000_000, "one bit, at the limit");
        assert_eq!(decoded(&image(20_000, 32_001, 1)), 0, "one bit, past it");
        assert_eq!(decoded(&image(1, 80_000_000, 1)), 80_000_000, "one bit a sample wide, a byte a row, at the limit");
        assert_eq!(decoded(&image(1, 80_000_001, 1)), 0, "one bit a sample wide, past it");
        assert_eq!(decoded(&image(10_000, 8_000, 8)), 80_000_000, "eight bits, at theirs");
        assert_eq!(decoded(&image(10_000, 8_001, 8)), 0, "eight bits, past theirs");
    }

    /// A zero-wide image isn't decoded: its rows hold no bytes, but its filters would be allowed
    /// three a row.
    #[test]
    fn a_zero_wide_image_is_not_decoded() {
        let mut dict = Dict::new();
        dict.set(b"Width".to_vec(), Object::Int(0));
        dict.set(b"Height".to_vec(), Object::Int(1_000_000));
        dict.set(b"ImageMask".to_vec(), Object::Bool(true));
        let s = Stream::flate(dict, &vec![0u8; 1 << 20]);
        let mut budget = ImageBudget::with_work(1 << 40);
        assert!(one_bit(&Document::new_empty(), &s, true, false, &mut budget).is_none());
        assert_eq!(budget.work_left(), 1 << 40);
    }

    /// Only what redaction can store again without the dictionary shares one: an image mask, or
    /// DeviceGray named directly, of at most 2^26 pixels.
    #[test]
    fn only_what_redaction_can_store_again_shares_a_dictionary() {
        let dict = |entries: Vec<(&str, Object)>| {
            let mut d = Dict::new();
            for (k, v) in entries {
                d.set(k.as_bytes().to_vec(), v);
            }
            d
        };
        let sized = |w: i64, h: i64, cs: Object| dict(vec![("Width", Object::Int(w)), ("Height", Object::Int(h)), ("ColorSpace", cs)]);
        assert!(shares(&sized(8192, 8192, Object::name("DeviceGray"))));
        assert!(!shares(&sized(8192, 8193, Object::name("DeviceGray"))), "a row past 2^26 pixels");
        assert!(shares(&dict(vec![("Width", Object::Int(8)), ("Height", Object::Int(8)), ("ImageMask", Object::Bool(true))])));
        let device_n =
            Object::Array(vec![Object::name("DeviceN"), Object::Array(vec![Object::name("Black")]), Object::name("DeviceGray"), Object::Null]);
        assert!(!shares(&sized(8, 8, device_n)));
        assert!(!shares(&sized(8, 8, Object::name("CalGray"))));
        assert!(!shares(&sized(8, 8, Object::Ref(ObjRef { num: 3, generation: 0 }))), "a colour space by reference");
        assert!(!shares(&dict(vec![("ColorSpace", Object::name("DeviceGray"))])), "no size");
    }

    #[test]
    fn pixel_reader_rejects_hostile_dimensions_before_decoding() {
        for (width, height, channels) in [(-1, 1, 1), (0, 1, 1), (i64::from(u32::MAX) + 101, 1, 1), (80_000_001, 1, 1), (2, 2, usize::MAX)] {
            let mut dict = Dict::new();
            dict.set(b"Width".to_vec(), Object::Int(width));
            dict.set(b"Height".to_vec(), Object::Int(height));
            let stream = Stream::from_raw(dict, vec![0; 4]);
            assert!(
                pixels(&Document::new_empty(), &stream, channels, &mut ImageBudget::with_work(u64::MAX)).is_none(),
                "{width} x {height} x {channels}"
            );
        }
        let mut dict = Dict::new();
        dict.set(b"Width".to_vec(), Object::Int(2));
        dict.set(b"Height".to_vec(), Object::Int(2));
        let stream = Stream::from_raw(dict, vec![1, 2, 3, 4, 5]);
        assert_eq!(pixels(&Document::new_empty(), &stream, 1, &mut ImageBudget::with_work(u64::MAX)), Some(vec![1, 2, 3, 4]));
    }

    /// JBIG2 alone, with Group 4 asked for, is decoded only to be resampled. A cost guard: dropped,
    /// no output changes, and an ordinary scan pays a quarter of a second a page for nothing. Behind
    /// another filter it can still be stored again, as Group 4 can.
    #[test]
    fn a_jbig2_image_alone_is_not_decoded_for_group_4_unless_it_is_resampled() {
        let coded = pdfcraft_filters::encode_jbig2_generic(&[0xFF; 4], 16, 2).unwrap();
        let hex: Vec<u8> = coded.iter().flat_map(|b| format!("{b:02x}").into_bytes()).chain(*b">").collect();
        let image = |filter: Object, data: Vec<u8>| {
            let mut dict = Dict::new();
            dict.set(b"Width".to_vec(), Object::Int(16));
            dict.set(b"Height".to_vec(), Object::Int(2));
            dict.set(b"BitsPerComponent".to_vec(), Object::Int(1));
            dict.set(b"ColorSpace".to_vec(), Object::name("DeviceGray"));
            dict.set(b"Filter".to_vec(), filter);
            Stream::from_raw(dict, data)
        };
        let settings = MonoSettings { compression: MonoCompression::CcittG4, ..MonoSettings::REDUCE };
        let decoded = |s: &Stream, settings: &MonoSettings| {
            DECODED_PIXELS.with(|c| c.set(0));
            mono(&Document::new_empty(), s, 300.0, false, settings, None, &mut ImageBudget::with_work(u64::MAX));
            DECODED_PIXELS.with(|c| c.get())
        };
        let alone = image(Object::name("JBIG2Decode"), coded.clone());
        assert_eq!(decoded(&alone, &settings), 0, "alone, for Group 4, below the threshold");
        let behind = image(Object::Array(vec![Object::name("ASCIIHexDecode"), Object::name("JBIG2Decode")]), hex);
        assert!(decoded(&behind, &settings) > 0, "behind another filter it can be stored again");
        let jbig2 = MonoSettings { compression: MonoCompression::Jbig2, ..MonoSettings::REDUCE };
        assert!(decoded(&alone, &jbig2) > 0, "stored as JBIG2 its symbols may come out smaller");
    }

    /// A run has one allowance for all its JBIG2 images. Those past it stay as they are, and the
    /// report says how many: a file of thousands of them can't hold a run for hours.
    #[test]
    fn jbig2_images_past_the_runs_allowance_stay_as_they_are() {
        let coded = pdfcraft_filters::encode_jbig2_generic(&[0xF0; 4], 16, 2).unwrap();
        let mut dict = Dict::new();
        dict.set(b"Type".to_vec(), Object::name("XObject"));
        dict.set(b"Subtype".to_vec(), Object::name("Image"));
        dict.set(b"Width".to_vec(), Object::Int(16));
        dict.set(b"Height".to_vec(), Object::Int(2));
        dict.set(b"BitsPerComponent".to_vec(), Object::Int(1));
        dict.set(b"ColorSpace".to_vec(), Object::name("DeviceGray"));
        dict.set(b"Filter".to_vec(), Object::name("JBIG2Decode"));
        let image = Stream::from_raw(dict, coded);
        let mut cost = ImageBudget::with_work(u64::MAX);
        cost.decode(&Document::new_empty(), &image, 1 << 20).unwrap();
        let cost = u64::MAX - cost.work_left();

        let mut doc = Document::new_empty();
        let refs = [doc.add(Object::Stream(image.clone())), doc.add(Object::Stream(image.clone())), doc.add(Object::Stream(image.clone()))];
        let mut xobjects = Dict::new();
        for (i, r) in refs.iter().enumerate() {
            xobjects.set(format!("I{i}").into_bytes(), Object::Ref(*r));
        }
        let mut resources = Dict::new();
        resources.set(b"XObject".to_vec(), Object::Dict(xobjects));
        // Drawn small enough, at 720 ppi, for the settings to resample all three.
        let content = doc.add(Object::Stream(Stream::flate(Dict::new(), b"q 1.6 0 0 .2 0 0 cm /I0 Do /I1 Do /I2 Do Q")));
        let mut page = Dict::new();
        page.set(b"Type".to_vec(), Object::name("Page"));
        page.set(b"Resources".to_vec(), Object::Dict(resources));
        page.set(b"Contents".to_vec(), Object::Ref(content));
        let page = doc.add(Object::Dict(page));

        let settings = Settings { mono: MonoSettings { compression: MonoCompression::CcittG4, ..MonoSettings::REDUCE }, ..Settings::default() };
        let mut report = Report::default();
        let mut budget = ImageBudget::with_work(2 * cost);
        run(&mut doc, &[page], &settings, &mut report, &mut |_| true, &mut budget).unwrap();
        assert_eq!(report.images_refused, 1);
        assert_eq!(budget.work_left(), 0, "two decoded and the third refused");
        assert_eq!(report.images_resampled, 2);
        let changed = refs.iter().filter(|r| matches!(&*doc.get(**r), Object::Stream(s) if *s != image)).count();
        assert_eq!(changed, 2, "the third is as it was");
    }

    /// An allowance that runs out refuses the same pictures with any number of threads as it does
    /// one after another.
    #[test]
    fn the_allowance_refuses_the_same_pictures_with_any_number_of_threads() {
        let picture = |shade: u32| {
            let mut dict = Dict::new();
            dict.set(b"Type".to_vec(), Object::name("XObject"));
            dict.set(b"Subtype".to_vec(), Object::name("Image"));
            dict.set(b"Width".to_vec(), Object::Int(400));
            dict.set(b"Height".to_vec(), Object::Int(400));
            dict.set(b"BitsPerComponent".to_vec(), Object::Int(8));
            dict.set(b"ColorSpace".to_vec(), Object::name("DeviceGray"));
            let samples: Vec<u8> = (0..400u32 * 400).map(|i| (i.wrapping_mul(shade + 3) % 251) as u8).collect();
            Stream::flate(dict, &samples)
        };
        let build = || {
            let mut doc = Document::new_empty();
            // A few of different sizes, so what's left when the allowance ends depends on the order.
            let refs: Vec<ObjRef> = (0..40u32).map(|i| doc.add(Object::Stream(picture(i)))).collect();
            let mut xobjects = Dict::new();
            let mut content = String::from("q 72 0 0 72 0 0 cm ");
            for (i, r) in refs.iter().enumerate() {
                xobjects.set(format!("I{i}").into_bytes(), Object::Ref(*r));
                content.push_str(&format!("/I{i} Do "));
            }
            content.push('Q');
            let mut resources = Dict::new();
            resources.set(b"XObject".to_vec(), Object::Dict(xobjects));
            let content = doc.add(Object::Stream(Stream::flate(Dict::new(), content.as_bytes())));
            let mut page = Dict::new();
            page.set(b"Type".to_vec(), Object::name("Page"));
            page.set(b"Resources".to_vec(), Object::Dict(resources));
            page.set(b"Contents".to_vec(), Object::Ref(content));
            let page = doc.add(Object::Dict(page));
            (doc, refs, page)
        };
        let run_with = |work: u64, workers: usize| {
            let (mut doc, refs, page) = build();
            let settings = Settings { workers: Some(workers), ..Settings::default() };
            let (mut report, mut budget) = (Report::default(), ImageBudget::with_work(work));
            run(&mut doc, &[page], &settings, &mut report, &mut |_| true, &mut budget).unwrap();
            let raws: Vec<Vec<u8>> = refs.iter().map(|r| if let Object::Stream(s) = &*doc.get(*r) { s.raw.to_vec() } else { Vec::new() }).collect();
            (format!("{report:?}"), budget.work_left(), raws)
        };
        let all = u64::MAX - run_with(u64::MAX, 1).1;
        // Past one batch of what threads run together, and part of the way through a picture.
        let work = all / 40 * 37 + all / 80;
        let one = run_with(work, 1);
        assert!(one.0.contains("images_refused: 3"), "{}", one.0);
        for workers in [2, 4, 8] {
            let many = run_with(work, workers);
            assert_eq!(many.0, one.0, "{workers} threads count the same");
            assert_eq!(many.1, one.1, "{workers} threads leave the same allowance");
            assert!(many.2 == one.2, "{workers} threads store the same pictures");
        }
    }

    /// Images that aren't JBIG2 share the run's allowance too, both on the way to being resampled
    /// and on the way to being packed to a bit a sample: a file of filter bombs would hold a run
    /// as long as one of JBIG2, and those past it stay as they are.
    #[test]
    fn flate_images_past_the_runs_allowance_stay_as_they_are() {
        // Noise, resampled, or black and white, packed.
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        let noise: Vec<u8> = (0..256 * 256)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                seed as u8
            })
            .collect();
        let black_and_white: Vec<u8> = noise.iter().map(|v| if v & 1 == 0 { 0 } else { 255 }).collect();
        for (name, samples, settings) in [
            ("resampled", &noise, Settings::default()),
            (
                "packed",
                &black_and_white,
                Settings { mono: MonoSettings { compression: MonoCompression::CcittG4, ..MonoSettings::REDUCE }, ..Settings::default() },
            ),
        ] {
            let page_of = |images: usize| {
                let mut doc = Document::new_empty();
                let mut dict = Dict::new();
                dict.set(b"Subtype".to_vec(), Object::name("Image"));
                dict.set(b"Width".to_vec(), Object::Int(256));
                dict.set(b"Height".to_vec(), Object::Int(256));
                dict.set(b"BitsPerComponent".to_vec(), Object::Int(8));
                dict.set(b"ColorSpace".to_vec(), Object::name("DeviceGray"));
                let image = Stream::flate(dict, samples);
                let refs: Vec<ObjRef> = (0..images).map(|_| doc.add(Object::Stream(image.clone()))).collect();
                let mut xobjects = Dict::new();
                let mut drawn = String::from("q 10 0 0 10 0 0 cm ");
                for (i, r) in refs.iter().enumerate() {
                    xobjects.set(format!("I{i}").into_bytes(), Object::Ref(*r));
                    drawn.push_str(&format!("/I{i} Do "));
                }
                drawn.push('Q');
                let mut resources = Dict::new();
                resources.set(b"XObject".to_vec(), Object::Dict(xobjects));
                let content = doc.add(Object::Stream(Stream::flate(Dict::new(), drawn.as_bytes())));
                let mut page = Dict::new();
                page.set(b"Type".to_vec(), Object::name("Page"));
                page.set(b"Resources".to_vec(), Object::Dict(resources));
                page.set(b"Contents".to_vec(), Object::Ref(content));
                let page = doc.add(Object::Dict(page));
                (doc, page, refs, image)
            };
            let (mut doc, page, ..) = page_of(1);
            let mut budget = ImageBudget::with_work(u64::MAX);
            let mut report = Report::default();
            run(&mut doc, &[page], &settings, &mut report, &mut |_| true, &mut budget).unwrap();
            let cost = u64::MAX - budget.work_left();
            assert!(cost > 0, "{name}");
            assert_eq!(report.images_refused, 0, "{name}");

            let (mut doc, page, refs, image) = page_of(3);
            let mut budget = ImageBudget::with_work(2 * cost);
            let mut report = Report::default();
            run(&mut doc, &[page], &settings, &mut report, &mut |_| true, &mut budget).unwrap();
            assert_eq!(report.images_refused, 1, "{name}: {report:?}");
            assert_eq!(budget.work_left(), 0, "{name}");
            let changed = refs.iter().filter(|r| matches!(&*doc.get(**r), Object::Stream(s) if *s != image)).count();
            assert_eq!(changed, 2, "{name}: the third is as it was");
        }
    }

    /// A picture's mask past the run's allowance stays as it is, counted as refused, as an image
    /// is; one the allowance paid for and that stays (its noise is no smaller as Group 4) isn't. The
    /// progress counts the masks with the pictures.
    #[test]
    fn a_mask_past_the_runs_allowance_stays_and_is_counted() {
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        let noise: Vec<u8> = (0..32 * 256)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                seed as u8
            })
            .collect();
        let page_of = |pictures: usize, masked: bool| {
            let mut doc = Document::new_empty();
            let mut xobjects = Dict::new();
            let mut drawn = String::from("q 10 0 0 10 0 0 cm ");
            let mut masks = Vec::new();
            for i in 0..pictures {
                let mut dict = Dict::new();
                dict.set(b"Subtype".to_vec(), Object::name("Image"));
                dict.set(b"Width".to_vec(), Object::Int(16));
                dict.set(b"Height".to_vec(), Object::Int(16));
                dict.set(b"BitsPerComponent".to_vec(), Object::Int(8));
                dict.set(b"ColorSpace".to_vec(), Object::name("DeviceCMYK"));
                if masked {
                    let mut mask = Dict::new();
                    mask.set(b"Subtype".to_vec(), Object::name("Image"));
                    mask.set(b"ImageMask".to_vec(), Object::Bool(true));
                    mask.set(b"Width".to_vec(), Object::Int(256));
                    mask.set(b"Height".to_vec(), Object::Int(256));
                    let mask = doc.add(Object::Stream(Stream::flate(mask, &noise)));
                    dict.set(b"Mask".to_vec(), Object::Ref(mask));
                    masks.push(mask);
                }
                let picture = doc.add(Object::Stream(Stream::flate(dict, &[0; 16 * 16 * 4])));
                xobjects.set(format!("I{i}").into_bytes(), Object::Ref(picture));
                drawn.push_str(&format!("/I{i} Do "));
            }
            drawn.push('Q');
            let mut resources = Dict::new();
            resources.set(b"XObject".to_vec(), Object::Dict(xobjects));
            let content = doc.add(Object::Stream(Stream::flate(Dict::new(), drawn.as_bytes())));
            let mut page = Dict::new();
            page.set(b"Type".to_vec(), Object::name("Page"));
            page.set(b"Resources".to_vec(), Object::Dict(resources));
            page.set(b"Contents".to_vec(), Object::Ref(content));
            let page = doc.add(Object::Dict(page));
            (doc, page, masks)
        };
        let keep = crate::ImageSettings { downsample: false, compression: crate::Compression::Retain, ..crate::ImageSettings::REDUCE };
        let settings = Settings { color: keep, gray: keep, ..Settings::default() };
        let cost = |pictures: usize, masked: bool| {
            let (mut doc, page, _) = page_of(pictures, masked);
            let mut budget = ImageBudget::with_work(u64::MAX);
            let mut report = Report::default();
            run(&mut doc, &[page], &settings, &mut report, &mut |_| true, &mut budget).unwrap();
            assert_eq!(report.images_refused, 0);
            u64::MAX - budget.work_left()
        };
        let mask = cost(1, true) - cost(1, false);
        assert!(mask > 0);
        let (mut doc, page, masks) = page_of(3, true);
        let before: Vec<_> = masks.iter().map(|m| doc.get(*m)).collect();
        let mut budget = ImageBudget::with_work(cost(3, false) + 2 * mask);
        let mut report = Report::default();
        let mut last = None;
        let mut progress = |stage: Stage| {
            if let Stage::Images { done, total } = stage {
                last = Some((done, total));
            }
            true
        };
        run(&mut doc, &[page], &settings, &mut report, &mut progress, &mut budget).unwrap();
        assert_eq!((report.images, report.images_refused), (6, 1), "{report:?}");
        assert_eq!(last, Some((6, 6)), "three pictures and their three masks");
        assert!(masks.iter().zip(&before).all(|(m, b)| doc.get(*m) == *b), "every mask stays as it was");
    }

    /// An image the allowance ran out on between being packed and being resampled is rewritten,
    /// as the packed one, so it isn't one that stayed as it was.
    #[test]
    fn a_packed_image_isnt_counted_as_refused() {
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        let samples: Vec<u8> = (0..256 * 256)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                if seed & 1 == 0 { 0 } else { 255 }
            })
            .collect();
        let mut doc = Document::new_empty();
        let mut dict = Dict::new();
        dict.set(b"Subtype".to_vec(), Object::name("Image"));
        dict.set(b"Width".to_vec(), Object::Int(256));
        dict.set(b"Height".to_vec(), Object::Int(256));
        dict.set(b"BitsPerComponent".to_vec(), Object::Int(8));
        dict.set(b"ColorSpace".to_vec(), Object::name("DeviceGray"));
        let image = Stream::flate(dict, &samples);
        let read = (image.raw.len() + samples.len()) as u64 + pdfcraft_filters::FLATE_READ_WORK * image.raw.len() as u64 + 256 * 256;
        let original = doc.add(Object::Stream(image.clone()));
        let mut xobjects = Dict::new();
        xobjects.set(b"I0".to_vec(), Object::Ref(original));
        let mut resources = Dict::new();
        resources.set(b"XObject".to_vec(), Object::Dict(xobjects));
        let content = doc.add(Object::Stream(Stream::flate(Dict::new(), b"q 10 0 0 10 0 0 cm /I0 Do Q")));
        let mut page = Dict::new();
        page.set(b"Type".to_vec(), Object::name("Page"));
        page.set(b"Resources".to_vec(), Object::Dict(resources));
        page.set(b"Contents".to_vec(), Object::Ref(content));
        let page = doc.add(Object::Dict(page));
        let settings = Settings { mono: MonoSettings { compression: MonoCompression::CcittG4, ..MonoSettings::REDUCE }, ..Settings::default() };
        let mut report = Report::default();
        let mut budget = ImageBudget::with_work(read);
        run(&mut doc, &[page], &settings, &mut report, &mut |_| true, &mut budget).unwrap();
        assert_eq!(budget.refused(), 1, "its second read was refused");
        assert_eq!(report.images_refused, 0, "{report:?}");
        assert_eq!(report.images_recompressed + report.images_resampled, 1, "{report:?}");
        assert!(matches!(&*doc.get(original), Object::Stream(s) if *s != image));
    }

    /// An image the run has no use for stayed as it was too, but nothing refused it: this one is
    /// too small to compress and drawn at no more than its size.
    #[test]
    fn an_image_left_alone_isnt_counted_as_refused() {
        let mut doc = Document::new_empty();
        let mut dict = Dict::new();
        dict.set(b"Subtype".to_vec(), Object::name("Image"));
        dict.set(b"Width".to_vec(), Object::Int(8));
        dict.set(b"Height".to_vec(), Object::Int(8));
        dict.set(b"BitsPerComponent".to_vec(), Object::Int(8));
        dict.set(b"ColorSpace".to_vec(), Object::name("DeviceGray"));
        let image = doc.add(Object::Stream(Stream::flate(dict, &[0x80; 64])));
        let mut xobjects = Dict::new();
        xobjects.set(b"I0".to_vec(), Object::Ref(image));
        let mut resources = Dict::new();
        resources.set(b"XObject".to_vec(), Object::Dict(xobjects));
        let content = doc.add(Object::Stream(Stream::flate(Dict::new(), b"q 72 0 0 72 0 0 cm /I0 Do Q")));
        let mut page = Dict::new();
        page.set(b"Type".to_vec(), Object::name("Page"));
        page.set(b"Resources".to_vec(), Object::Dict(resources));
        page.set(b"Contents".to_vec(), Object::Ref(content));
        let page = doc.add(Object::Dict(page));
        let mut report = Report::default();
        run(&mut doc, &[page], &Settings::default(), &mut report, &mut |_| true, &mut ImageBudget::with_work(u64::MAX)).unwrap();
        assert_eq!((report.images, report.images_refused), (1, 0), "{report:?}");
    }

    /// A JPEG pays for its samples before it is decoded, however few bytes it takes: past what is
    /// left it isn't, and counts as refused.
    #[test]
    fn a_jpeg_pays_for_its_samples() {
        let mut dict = Dict::new();
        dict.set(b"Width".to_vec(), Object::Int(16));
        dict.set(b"Height".to_vec(), Object::Int(8));
        dict.set(b"BitsPerComponent".to_vec(), Object::Int(8));
        dict.set(b"ColorSpace".to_vec(), Object::name("DeviceRGB"));
        let jpeg = image_stream(&dict, &[120; 16 * 8 * 3], 3, 16, 8, Compression::Jpeg(60), false).expect("a JPEG");
        let doc = Document::new_empty();
        let cost = 2 * 16 * 8 * 3 + 4 * jpeg.raw.len() as u64;
        let mut budget = ImageBudget::with_work(cost);
        assert_eq!(pixels(&doc, &jpeg, 3, &mut budget).map(|p| p.len()), Some(16 * 8 * 3));
        assert_eq!((budget.work_left(), budget.refused()), (0, 0), "exactly that");
        let mut budget = ImageBudget::with_work(cost - 1);
        assert!(pixels(&doc, &jpeg, 3, &mut budget).is_none());
        assert_eq!((budget.work_left(), budget.refused()), (0, 1));
    }

    /// A soft mask resampled with its image is read from the same allowance as the image.
    #[test]
    fn a_soft_mask_resampled_with_its_image_spends_the_allowance() {
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        let noise: Vec<u8> = (0..256 * 256)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                seed as u8
            })
            .collect();
        let image = |space: &str| {
            let mut dict = Dict::new();
            dict.set(b"Subtype".to_vec(), Object::name("Image"));
            dict.set(b"Width".to_vec(), Object::Int(256));
            dict.set(b"Height".to_vec(), Object::Int(256));
            dict.set(b"BitsPerComponent".to_vec(), Object::Int(8));
            dict.set(b"ColorSpace".to_vec(), Object::name(space));
            Stream::flate(dict, &noise)
        };
        let mut doc = Document::new_empty();
        let mask = image("DeviceGray");
        let cost = (mask.raw.len() + noise.len()) as u64 + pdfcraft_filters::FLATE_READ_WORK * mask.raw.len() as u64 + 256 * 256;
        let masked = doc.add(Object::Stream(mask));
        let mut with_mask = image("DeviceGray");
        with_mask.dict.set(b"SMask".to_vec(), Object::Ref(masked));
        let spent = |s: &Stream| {
            let mut budget = ImageBudget::with_work(u64::MAX);
            let desc = Desc { n: Some(1), kind: Kind::Plain };
            process(&doc, s, 720.0, &Settings::default(), &desc, &mut budget).expect("resampled, and smaller");
            u64::MAX - budget.work_left()
        };
        assert_eq!(spent(&with_mask), spent(&image("DeviceGray")) + cost);
    }

    /// Decoded only to be resampled, what can't be averaged whatever it holds isn't decoded, so it
    /// takes nothing from the images that can be, and isn't counted as refused past the allowance.
    #[test]
    fn a_jbig2_image_that_cant_be_averaged_spends_nothing() {
        let image = |edit: &dyn Fn(&mut Dict)| {
            let mut dict = Dict::new();
            dict.set(b"Subtype".to_vec(), Object::name("Image"));
            dict.set(b"Width".to_vec(), Object::Int(16));
            dict.set(b"Height".to_vec(), Object::Int(2));
            dict.set(b"BitsPerComponent".to_vec(), Object::Int(1));
            dict.set(b"ColorSpace".to_vec(), Object::name("DeviceGray"));
            dict.set(b"Filter".to_vec(), Object::name("JBIG2Decode"));
            edit(&mut dict);
            Stream::from_raw(dict, pdfcraft_filters::encode_jbig2_generic(&[0xF0; 4], 16, 2).unwrap())
        };
        let spent_at = |target_ppi: f64, s: &Stream, defaults: bool| {
            let settings = MonoSettings { compression: MonoCompression::Retain, above_ppi: 100.0, target_ppi, ..MonoSettings::REDUCE };
            let mut budget = ImageBudget::with_work(u64::MAX);
            let _ = mono(&Document::new_empty(), s, 720.0, defaults, &settings, None, &mut budget);
            u64::MAX - budget.work_left()
        };
        let spent = |s: &Stream, defaults: bool| spent_at(300.0, s, defaults);
        let plain = image(&|_| {});
        assert_eq!(spent_at(720.0, &plain, false), 0, "already at the target");
        assert!(spent_at(719.0, &plain, false) > 0, "just above it");
        assert!(spent(&plain, false) > 0, "one that can be averaged is decoded");
        assert_eq!(spent(&plain, true), 0, "drawn where a device colour space is remapped");
        let width = |w: i64| image(&move |d| d.set(b"Width".to_vec(), Object::Int(w)));
        let widest = i64::from(pdfcraft_filters::MAX_CCITT_COLUMNS);
        assert!(spent(&width(widest), false) > 0, "the widest that can be averaged is decoded");
        assert_eq!(spent(&width(widest + 1), false), 0, "too wide to average");
        let tinted = image(&|d| d.set(b"ColorSpace".to_vec(), Object::Array(vec![Object::name("CalGray"), Object::Dict(Dict::new())])));
        assert_eq!(spent(&tinted, false), 0, "no way to tell which sample is dark");
    }

    /// A JPEG larger than its dictionary says is refused from its header, before its pixels are decoded.
    #[test]
    fn a_jpeg_of_another_size_than_its_dictionary_is_not_decoded() {
        let data = jpeg(&vec![128; 1000 * 1000], 1, 1000, 1000, 50).unwrap_or_default();
        let stream = |w: i64, h: i64| {
            let mut dict = Dict::new();
            dict.set(b"Width".to_vec(), Object::Int(w));
            dict.set(b"Height".to_vec(), Object::Int(h));
            dict.set(b"Filter".to_vec(), Object::name("DCTDecode"));
            Stream::from_raw(dict, data.clone())
        };
        DECODED_PIXELS.with(|c| c.set(0));
        assert!(pixels(&Document::new_empty(), &stream(10, 10), 1, &mut ImageBudget::with_work(u64::MAX)).is_none());
        assert_eq!(DECODED_PIXELS.with(|c| c.get()), 0, "pixels decoded");
        assert_eq!(pixels(&Document::new_empty(), &stream(1000, 1000), 1, &mut ImageBudget::with_work(u64::MAX)).map(|p| p.len()), Some(1000 * 1000));
    }

    /// Resampling goes through no more than one of the two sizes holds, whatever their proportions:
    /// the first three shapes asked for 160 GB and more on the way, and that aborted the process.
    /// The last two would ask for 10 GB and 30 GB if they went across first, which is why the way
    /// round depends on the shapes. A flat picture stays flat, and pictures of ordinary proportions
    /// resample as they always did.
    #[test]
    fn resampling_across_proportions_takes_the_memory_of_neither_product() {
        let shapes = [
            (100_000u32, 1u32, 1u32, 100_000u32, 1usize),
            (1_000_000, 1, 4, 100_000, 1),
            (100_000, 1, 1, 100_000, 3),
            (1, 100_000, 100_000, 1, 1),
            (1, 100_000, 100_000, 1, 3),
        ];
        for (w, h, nw, nh, n) in shapes {
            let px = vec![0x60; (w * h) as usize * n];
            let out = resample(&px, n, w, h, nw, nh).unwrap();
            assert_eq!(out.len(), (nw * nh) as usize * n);
            assert!(out.iter().all(|v| v.abs_diff(0x60) <= 1), "{w} × {h} to {nw} × {nh}");
        }
        let (w, h, nw, nh) = (40u32, 30u32, 20u32, 15u32);
        let px: Vec<u8> = (0..w * h).map(|i| (i * 7 % 251) as u8).collect();
        let image = image::GrayImage::from_raw(w, h, px.clone()).unwrap();
        let direct = image::imageops::resize(&image, nw, nh, image::imageops::FilterType::CatmullRom).into_raw();
        assert_eq!(resample(&px, 1, w, h, nw, nh).unwrap(), direct, "as it was");
    }

    /// The long way round is for proportions far apart: up to a quarter over the larger picture the
    /// buffer is no danger, and that scales as it always did, to the byte. Noise, as a flat picture comes
    /// out the same either way.
    #[test]
    fn proportions_up_to_the_limit_resample_as_they_did() {
        let noise = |w: u32, h: u32| -> Vec<u8> {
            let mut seed = 0x2545_F491_4F6C_DD1Du64;
            (0..w * h)
                .map(|_| {
                    seed ^= seed << 13;
                    seed ^= seed >> 7;
                    seed ^= seed << 17;
                    seed as u8
                })
                .collect()
        };
        let direct = |px: &[u8], w, h, nw, nh| {
            let image = image::GrayImage::from_raw(w, h, px.to_vec()).unwrap();
            image::imageops::resize(&image, nw, nh, image::imageops::FilterType::CatmullRom).into_raw()
        };
        // Each exactly a quarter over the larger: the source's size, then the target's.
        for (w, h, nw, nh) in [(25, 16, 10, 20), (20, 5, 16, 25)] {
            let px = noise(w, h);
            assert_eq!(resample(&px, 1, w, h, nw, nh).unwrap(), direct(&px, w, h, nw, nh), "{w} × {h} to {nw} × {nh}");
        }
        // A step past it goes the long way, which is how to tell.
        let px = noise(25, 15);
        assert_ne!(resample(&px, 1, 25, 15, 10, 20).unwrap(), direct(&px, 25, 15, 10, 20));
        // A picture of the size asked for comes through as it is.
        let px = noise(20, 10);
        assert_eq!(resample(&px, 1, 20, 10, 20, 10).unwrap(), px);
    }
}

#[cfg(test)]
mod tests {
    use pdfcraft_cos::{DecodeBudget, Dict, Document, MAX_PAGE_DECODED, Object, Stream};

    #[test]
    fn repeated_content_references_share_one_decode_budget() {
        let mut doc = Document::new_empty();
        let stream = doc.add(Stream::flate(Dict::new(), &vec![b' '; 1 << 20]));
        let contents = Object::Array(vec![Object::Ref(stream); 300]);
        let data = super::content_bytes(&doc, &contents, &mut DecodeBudget::page());
        assert!(data.is_none_or(|d| d.len() <= MAX_PAGE_DECODED + 300));
    }
}

#[cfg(test)]
mod downsample_tests {
    use super::{dark_is_one, downsample_bits};
    use pdfcraft_cos::{Dict, Document, Object};

    /// [`downsample_bits`] the slow way: each new pixel's area against every source pixel's.
    fn naive(data: &[u8], w: u32, h: u32, nw: u32, nh: u32, dark_one: bool) -> Vec<u8> {
        let (stride, nstride) = ((w as usize).div_ceil(8), (nw as usize).div_ceil(8));
        let (w, h, nw, nh) = (u64::from(w), u64::from(h), u64::from(nw), u64::from(nh));
        let mut out = vec![0u8; nstride * nh as usize];
        for j in 0..nh {
            for i in 0..nw {
                let mut ones = 0;
                for y in 0..h {
                    for x in 0..w {
                        let across = ((i + 1) * w).min((x + 1) * nw).saturating_sub((i * w).max(x * nw));
                        let down = ((j + 1) * h).min((y + 1) * nh).saturating_sub((j * h).max(y * nh));
                        if data[y as usize * stride + x as usize / 8] & (0x80 >> (x % 8)) != 0 {
                            ones += across * down;
                        }
                    }
                }
                if 2 * ones > w * h || (dark_one && 2 * ones == w * h) {
                    out[j as usize * nstride + i as usize / 8] |= 0x80 >> (i % 8);
                }
            }
        }
        out
    }

    #[test]
    fn each_new_pixel_takes_the_sample_covering_more_of_it() {
        // 4 × 2 to 2 × 1: three 1s of four on the left, none on the right.
        assert_eq!(downsample_bits(&[0b1100_0000, 0b1000_0000], 4, 2, 2, 1, false).map(|(out, _)| out), Some(vec![0b1000_0000]));
        // A tie gives the dark sample: 0, black in grey, so a black line half a new pixel wide
        // stays (the second of four white columns is black); a white one that thin on black doesn't.
        assert_eq!(downsample_bits(&[0b1011_0000, 0b1011_0000], 4, 2, 2, 1, false).map(|(out, _)| out), Some(vec![0b0100_0000]));
        assert_eq!(downsample_bits(&[0b0100_0000, 0b0100_0000], 4, 2, 2, 1, false).map(|(out, _)| out), Some(vec![0]));
        // With 1 the dark sample (an inverting decode array, a separation), that line is a 1.
        assert_eq!(downsample_bits(&[0b0100_0000, 0b0100_0000], 4, 2, 2, 1, true).map(|(out, _)| out), Some(vec![0b1000_0000]));
        assert_eq!(downsample_bits(&[0b1011_0000, 0b1011_0000], 4, 2, 2, 1, true).map(|(out, _)| out), Some(vec![0b1100_0000]));
        // The same size gives the same bits; padding bits are 0.
        assert_eq!(downsample_bits(&[0b1010_1111], 3, 1, 3, 1, false).map(|(out, _)| out), Some(vec![0b1010_0000]));
        // 3 to 2 across: the middle column counts half to each new one.
        assert_eq!(downsample_bits(&[0b1100_0000], 3, 1, 2, 1, false).map(|(out, _)| out), Some(vec![0b1000_0000]));
    }

    /// The dark sample: 0 in grey and of an image mask, the other way round with an inverting decode
    /// array; none known for a separation, nor for an indexed image without a palette (see the next
    /// test), nor with a decode array that isn't two numbers.
    #[test]
    fn the_dark_sample_follows_the_colour_space_and_decode_array() {
        let doc = Document::new_empty();
        let image = |entries: &[(&str, Object)]| {
            let mut d = Dict::new();
            for (k, v) in entries {
                d.set(k.as_bytes().to_vec(), v.clone());
            }
            d
        };
        let inverted = ("Decode", Object::Array(vec![1.into(), 0.into()]));
        let grey = ("ColorSpace", Object::name("DeviceGray"));
        let mask = ("ImageMask", Object::Bool(true));
        let separation =
            ("ColorSpace", Object::Array(vec![Object::name("Separation"), Object::name("Spot"), Object::name("DeviceCMYK"), Object::Null]));
        let indexed = ("ColorSpace", Object::Array(vec![Object::name("Indexed"), Object::name("DeviceGray"), 1.into(), Object::Null]));
        for (entries, dark_one) in [
            (vec![grey.clone()], Some(false)),
            (vec![grey, inverted.clone()], Some(true)),
            (vec![mask.clone()], Some(false)),
            (vec![mask, inverted.clone()], Some(true)),
            (vec![separation.clone()], None),
            (vec![separation, inverted.clone()], None),
            // A palette that isn't there says nothing.
            (vec![indexed.clone()], None),
            (vec![indexed, inverted], None),
            (vec![("ColorSpace", Object::name("DeviceGray")), ("Decode", Object::Array(vec![Object::name("x"), 0.into()]))], None),
        ] {
            assert_eq!(dark_is_one(&doc, &image(&entries)), dark_one, "{entries:?}");
        }
    }

    /// An indexed image's dark sample is the one picking the darker palette entry, after its decode
    /// array: over DeviceGray and DeviceRGB (by luma, each weight checked), with the table a string
    /// or a stream, directly or by reference. Another base (CMYK, calibrated, an ICC profile, a
    /// resource name), two entries alike, an entry the table doesn't hold, and a `hival` past 255
    /// say nothing.
    #[test]
    fn an_indexed_images_palette_says_which_sample_is_dark() {
        let mut doc = Document::new_empty();
        let string = |bytes: &[u8]| Object::String(pdfcraft_cos::PdfString::literal(bytes.to_vec()));
        let referenced = doc.add(string(&[255, 0]));
        let stream = doc.add(Object::Stream(pdfcraft_cos::Stream::flate(Dict::new(), &[0, 0, 0, 255, 255, 255])));
        let cal = |name: &str| Object::Array(vec![Object::name(name), Object::Dict(Dict::new())]);
        let indexed = |base: Object, hival: i64, table: Object| {
            let mut d = Dict::new();
            d.set(b"ColorSpace".to_vec(), Object::Array(vec![Object::name("Indexed"), base, hival.into(), table]));
            d
        };
        let inverted = |mut d: Dict| {
            d.set(b"Decode".to_vec(), Object::Array(vec![1.into(), 0.into()]));
            d
        };
        for (d, dark_one, what) in [
            (indexed(Object::name("DeviceGray"), 1, string(&[0, 255])), Some(false), "grey, black first"),
            (indexed(Object::name("DeviceGray"), 1, string(&[255, 0])), Some(true), "grey, white first"),
            (indexed(Object::name("DeviceGray"), 1, string(&[90, 89])), Some(true), "two greys a step apart"),
            (inverted(indexed(Object::name("DeviceGray"), 1, string(&[255, 0]))), Some(false), "white first, inverted"),
            (indexed(Object::name("DeviceGray"), 1, Object::Ref(referenced)), Some(true), "the table by reference"),
            (indexed(Object::name("DeviceRGB"), 1, Object::Ref(stream)), Some(false), "RGB in a stream"),
            (indexed(Object::name("DeviceRGB"), 1, string(&[255, 255, 0, 0, 0, 255])), Some(true), "yellow, then blue"),
            // Pure red (76,245) is lighter than pure blue (29,070), and darker than green (149,685).
            (indexed(Object::name("DeviceRGB"), 1, string(&[255, 0, 0, 0, 0, 255])), Some(true), "red, then blue"),
            (indexed(Object::name("DeviceRGB"), 1, string(&[255, 0, 0, 0, 255, 0])), Some(false), "red, then green"),
            (indexed(Object::name("DeviceRGB"), 1, string(&[0, 0, 255, 0, 255, 0])), Some(false), "blue, then green"),
            // Blue (29,070) is lighter than grey 20 (20,000): the blue weight decides it.
            (indexed(Object::name("DeviceRGB"), 1, string(&[0, 0, 255, 20, 20, 20])), Some(true), "blue, then dark grey"),
            (indexed(Object::name("DeviceCMYK"), 1, string(&[0, 0, 0, 0, 0, 0, 0, 255])), None, "CMYK"),
            (indexed(cal("CalGray"), 1, string(&[200, 20])), None, "calibrated grey"),
            (indexed(cal("ICCBased"), 1, string(&[0, 255])), None, "an ICC profile"),
            (indexed(Object::name("CS0"), 1, string(&[0, 255])), None, "a resource name"),
            (indexed(Object::name("DeviceGray"), 1, string(&[7, 7])), None, "two entries alike"),
            (indexed(Object::name("DeviceGray"), 1, string(&[0])), None, "a table of one entry"),
            (indexed(Object::name("DeviceGray"), 0, string(&[0, 255])), None, "hival 0: both samples pick entry 0"),
            (indexed(Object::name("DeviceGray"), 256, string(&[0, 255])), None, "hival past 255"),
        ] {
            assert_eq!(dark_is_one(&doc, &d), dark_one, "{what}");
        }
    }

    #[test]
    fn what_it_cannot_resample_is_none() {
        assert_eq!(downsample_bits(&[0; 2], 4, 2, 5, 1, false).map(|(out, _)| out), None, "wider");
        assert_eq!(downsample_bits(&[0; 2], 4, 2, 2, 3, false).map(|(out, _)| out), None, "taller");
        assert_eq!(downsample_bits(&[0; 2], 4, 2, 0, 1, false).map(|(out, _)| out), None);
        assert_eq!(downsample_bits(&[0; 1], 4, 2, 2, 1, false).map(|(out, _)| out), None, "short rows");
        assert_eq!(downsample_bits(&[], u32::MAX, u32::MAX, 1, 1, true).map(|(out, _)| out), None);
    }

    proptest::proptest! {
        /// Any bitmap, to any size no larger, with either sample the dark one, gives what the slow
        /// way gives; all 1s stay all 1s.
        #[test]
        fn it_matches_the_slow_way(
            w in 1u32..40,
            h in 1u32..16,
            nw_part in 0.0f64..1.0,
            nh_part in 0.0f64..1.0,
            seed in proptest::collection::vec(0u8..=255, 1..64),
            dark_one: bool,
        ) {
            let (nw, nh) = (1 + (f64::from(w - 1) * nw_part) as u32, 1 + (f64::from(h - 1) * nh_part) as u32);
            let len = (w as usize).div_ceil(8) * h as usize;
            let data: Vec<u8> = seed.iter().cycle().take(len).copied().collect();
            proptest::prop_assert_eq!(downsample_bits(&data, w, h, nw, nh, dark_one).map(|(out, _)| out), Some(naive(&data, w, h, nw, nh, dark_one)));
            let white = downsample_bits(&vec![0xFF; len], w, h, nw, nh, dark_one).map(|(out, _)| out).unwrap();
            proptest::prop_assert_eq!(white, naive(&vec![0xFF; len], w, h, nw, nh, dark_one));
            proptest::prop_assert!(naive(&vec![0xFF; len], w, h, nw, nh, dark_one).iter().any(|b| *b != 0));
        }
    }
}

#[cfg(test)]
mod pack_tests {
    use super::{Pixel, packed_rows};

    /// Rows of one pixel of one bit, 1 white: each packed as it is.
    const WHITE_IS_1: Pixel = |v| Some(v == [1]);

    /// [`packed_rows`] packs rows it can read whole, and refuses any other shape, without reading
    /// past a row or allocating more than its samples: no pixels in a row, no components, samples
    /// of 3 bits, several components under 8 bits, rows shorter than their pixels, and a width far
    /// past the samples.
    #[test]
    fn packed_rows_refuses_rows_it_cannot_read_whole() {
        let samples = [0x80, 0x00, 0x80, 0x00];
        assert_eq!(packed_rows(&samples, 1, 1, 4, (1, 1, WHITE_IS_1)), Some(vec![0x80, 0x00, 0x80, 0x00]));
        for (row_len, w, n, bpc) in [(1, 0, 1, 1), (1, 1, 0, 8), (1, 1, 1, 3), (1, 1, 2, 4), (1, 9, 1, 1), (1, usize::MAX / 8, 1, 1)] {
            assert_eq!(packed_rows(&samples, row_len, w, 4, (n, bpc, WHITE_IS_1)), None, "row of {row_len} for {w} × {n} × {bpc}");
        }
    }
}

#[cfg(test)]
mod extended_tests {
    use super::*;

    /// Valid 4x2 8-bit grayscale JPEG 2000 codestream (samples 0 1 0 1 / 1 0 1 0).
    const JPX_4X2: &[u8] = &[
        0xff, 0x4f, 0xff, 0x51, 0x00, 0x29, 0x00, 0x00, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x07, 0x01, 0x01, 0xff,
        0x52, 0x00, 0x0c, 0x00, 0x00, 0x00, 0x01, 0x00, 0x01, 0x04, 0x04, 0x00, 0x01, 0xff, 0x5c, 0x00, 0x07, 0x40, 0x40, 0x48, 0x48, 0x50, 0xff,
        0x64, 0x00, 0x25, 0x00, 0x01, 0x43, 0x72, 0x65, 0x61, 0x74, 0x65, 0x64, 0x20, 0x62, 0x79, 0x20, 0x4f, 0x70, 0x65, 0x6e, 0x4a, 0x50, 0x45,
        0x47, 0x20, 0x76, 0x65, 0x72, 0x73, 0x69, 0x6f, 0x6e, 0x20, 0x32, 0x2e, 0x35, 0x2e, 0x34, 0xff, 0x90, 0x00, 0x0a, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x17, 0x00, 0x01, 0xff, 0x93, 0xcf, 0xb4, 0x08, 0x08, 0x67, 0x90, 0x07, 0x41, 0x08, 0xff, 0xd9,
    ];

    #[test]
    fn indexed_image_sample_and_palette_decoding_are_bounded() {
        let mut doc = Document::new_empty();
        let cs = Object::Array(vec![
            Object::name("Indexed"),
            Object::name("DeviceRGB"),
            1.into(),
            Object::String(pdfcraft_cos::PdfString::literal(vec![255, 0, 0, 0, 255, 0])),
        ]);

        let mut valid_dict = Dict::new();
        valid_dict.set(b"Type".to_vec(), Object::name("XObject"));
        valid_dict.set(b"Subtype".to_vec(), Object::name("Image"));
        valid_dict.set(b"Width".to_vec(), Object::Int(2));
        valid_dict.set(b"Height".to_vec(), Object::Int(2));
        valid_dict.set(b"BitsPerComponent".to_vec(), Object::Int(8));
        valid_dict.set(b"ColorSpace".to_vec(), cs.clone());
        let valid_stream = Stream::from_raw(valid_dict, vec![0, 1, 1, 0]);

        let desc = describe(&doc, &valid_stream, true, false).unwrap();
        let (px, n, _) = desc_samples(&doc, &valid_stream, &desc, &mut ImageBudget::with_work(u64::MAX)).unwrap();
        assert_eq!(n, 3);
        assert_eq!(px, vec![255, 0, 0, 0, 255, 0, 0, 255, 0, 255, 0, 0]);

        // Sample stream exceeding row allowance returns None.
        let mut bomb_dict = Dict::new();
        bomb_dict.set(b"Type".to_vec(), Object::name("XObject"));
        bomb_dict.set(b"Subtype".to_vec(), Object::name("Image"));
        bomb_dict.set(b"Width".to_vec(), Object::Int(2));
        bomb_dict.set(b"Height".to_vec(), Object::Int(2));
        bomb_dict.set(b"BitsPerComponent".to_vec(), Object::Int(8));
        bomb_dict.set(b"ColorSpace".to_vec(), cs);
        let bomb_stream = Stream::from_raw(bomb_dict, vec![0; 50_000]);
        let desc_bomb = describe(&doc, &bomb_stream, true, false).unwrap();
        assert!(desc_samples(&doc, &bomb_stream, &desc_bomb, &mut ImageBudget::with_work(u64::MAX)).is_none());

        // Compressed palette stream expanding past MAX_PALETTE is rejected before OOM.
        let big_palette = Stream::flate(Dict::new(), &vec![0u8; MAX_PALETTE + 1024]);
        let big_palette_ref = doc.add(Object::Stream(big_palette));
        let bomb_cs = Object::Array(vec![Object::name("Indexed"), Object::name("DeviceRGB"), 1.into(), Object::Ref(big_palette_ref)]);
        let mut p_dict = Dict::new();
        p_dict.set(b"Type".to_vec(), Object::name("XObject"));
        p_dict.set(b"Subtype".to_vec(), Object::name("Image"));
        p_dict.set(b"Width".to_vec(), Object::Int(2));
        p_dict.set(b"Height".to_vec(), Object::Int(2));
        p_dict.set(b"BitsPerComponent".to_vec(), Object::Int(8));
        p_dict.set(b"ColorSpace".to_vec(), bomb_cs);
        let p_stream = Stream::from_raw(p_dict, vec![0, 1, 1, 0]);
        assert!(describe(&doc, &p_stream, true, false).is_none(), "palette stream past MAX_PALETTE must be refused");
    }

    #[test]
    fn real_jpx_codestream_decodes_caps_and_respects_budget() {
        let doc = Document::new_empty();
        let mut dict = Dict::new();
        dict.set(b"Type".to_vec(), Object::name("XObject"));
        dict.set(b"Subtype".to_vec(), Object::name("Image"));
        dict.set(b"Width".to_vec(), Object::Int(4));
        dict.set(b"Height".to_vec(), Object::Int(2));
        dict.set(b"Filter".to_vec(), Object::name("JPXDecode"));
        // No /ColorSpace: inferred from codestream as grayscale.
        let s = Stream::from_raw(dict, JPX_4X2.to_vec());

        // Disabled when extended_formats is false.
        assert!(describe(&doc, &s, false, false).is_none());

        // Enabled: decodes to exact 4x2 grayscale samples and charges budget.
        let desc = describe(&doc, &s, true, false).unwrap();
        let mut budget = ImageBudget::with_work(u64::MAX);
        let (px, n, icc) = desc_samples(&doc, &s, &desc, &mut budget).unwrap();
        assert_eq!(n, 1);
        assert!(icc.is_none());
        assert_eq!(px, vec![0, 1, 0, 1, 1, 0, 1, 0]);
        assert!(budget.work_left() < u64::MAX, "JPX decode must charge ImageBudget");

        // Exhausted budget refuses decode and increments refused count.
        let mut empty = ImageBudget::with_work(0);
        assert!(desc_samples(&doc, &s, &desc, &mut empty).is_none());
        assert_eq!(empty.refused(), 1);

        // Process with max_image_dimension = 2 downsamples 4x2 JPX to 2x1 Flate (smaller than 126-byte JPX).
        let mut settings = Settings::default();
        settings.extended_formats = true;
        settings.max_image_dimension = Some(2);
        settings.gray.compression = Compression::Flate;
        let out = process(&doc, &s, 72.0, &settings, &desc, &mut ImageBudget::with_work(u64::MAX)).unwrap();
        assert!(out.jpx && out.capped);
        assert_eq!((out.new.dict.int(b"Width"), out.new.dict.int(b"Height")), (Some(2), Some(1)));
        assert_eq!(out.new.dict.name(b"ColorSpace"), Some(&b"DeviceGray"[..]));
    }

    #[test]
    fn dimension_cap_applies_to_packed_monochrome_images() {
        let mut doc = Document::new_empty();
        // 64x64 8-bit grayscale black-and-white image (top half black, bottom half white) drawn at
        // 72 ppi (so PPI downsampling won't trigger, only max_image_dimension = 32).
        let mut px = vec![0u8; 64 * 32];
        px.extend(vec![255u8; 64 * 32]);
        let mut d = Dict::new();
        d.set(b"Type".to_vec(), Object::name("XObject"));
        d.set(b"Subtype".to_vec(), Object::name("Image"));
        d.set(b"Width".to_vec(), Object::Int(64));
        d.set(b"Height".to_vec(), Object::Int(64));
        d.set(b"BitsPerComponent".to_vec(), Object::Int(8));
        d.set(b"ColorSpace".to_vec(), Object::name("DeviceGray"));
        let img = doc.add(Object::Stream(Stream::from_raw(d, px)));

        let mut settings = Settings::default();
        settings.max_image_dimension = Some(32);
        let decision = decide(&doc, img, 72.0, false, &settings, &mut ImageBudget::with_work(u64::MAX));
        match decision {
            Decision::Replace { new, capped, .. } => {
                assert!(capped, "mono packed image must record capped");
                assert_eq!((new.dict.int(b"Width"), new.dict.int(b"Height")), (Some(32), Some(32)));
            }
            _ => panic!("expected monochrome image to be capped and replaced"),
        }
    }
}
