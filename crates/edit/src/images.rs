//! Edit a PDF ▸ edit existing images and grouped artwork (Image/Form XObjects painted by `Do`
//! in its own content streams), and changing one: move/resize/rotate/flip (the `Do` is wrapped in
//! `q … cm … Q` with the extra transform), replace (it draws another XObject in the same place),
//! delete, or ungroup grouped artwork (its content drawn in place, see `ungroup`). Only the stream that draws it is rewritten, as a new object.

use kurbo::{BezPath, Point, Shape};
use pdfcraft_content::{Matrix, Op, Pieces, parse, serialize_ops};
use pdfcraft_cos::{Dict, Document, ObjRef, Object};
use std::sync::Arc;

use crate::EditError;
use crate::text::{ContentStream, content_streams, joined};

/// The identity of a soft mask (`/SMask`) in the PDF graphics state.
#[derive(Clone, Debug)]
pub(crate) struct MaskIdentity {
    // Share the owning ExtGState instead of copying an arbitrarily large inline mask on q/Q.
    // Its complete SMask value retains S, TR, BC and every other mask parameter, not just G.
    definition: Arc<Object>,
    ctm: Matrix,
}

impl PartialEq for MaskIdentity {
    fn eq(&self, other: &Self) -> bool {
        self.ctm == other.ctm && self.definition.as_dict().and_then(|d| d.get(b"SMask")) == other.definition.as_dict().and_then(|d| d.get(b"SMask"))
    }
}

/// An image drawn on a page.
#[derive(Clone, Debug, PartialEq)]
pub struct PageImage {
    /// Its box in user space.
    pub rect: [f64; 4],
    /// Visible frame after page and analytic path bounds. Hit testing also respects curve
    /// interiors, winding rules and holes, rather than intercepting their empty areas.
    pub visible_rect: Option<[f64; 4]>,
    /// Current page/path clip in user space. A private crop transforms with its image.
    pub clip_rect: Option<[f64; 4]>,
    /// The placement: image unit square or Form coordinates → user space.
    pub matrix: [f64; 6],
    /// The XObject resource name and object.
    pub name: String,
    pub object: Option<ObjRef>,
    /// Whether this is grouped Form artwork, edited as a whole (including its nested content).
    pub is_form: bool,
    /// Pixel size; zero for vector/grouped Form artwork.
    pub width: u32,
    pub height: u32,
    /// The content stream its `Do` (its first token) is in, and the `Do`'s index among the
    /// operators of the page's streams joined ([`pdfcraft_content::Pieces`]). For an image inside a
    /// form ([`reading_images`]), those of the page's `Do` that draws the form.
    pub stream: usize,
    pub op: usize,
    /// CTM before `Do`, excluding a Form's own Matrix.
    draw_matrix: [f64; 6],
    clips: Vec<ClipPath>,
}

impl PageImage {
    /// Whether an active clip was written by PdfCraft's image crop tool.
    pub fn has_editor_crop(&self) -> bool {
        self.clips.iter().any(|clip| clip.app_crop)
    }

    /// The `Do` operator that draws it, in the page's streams joined.
    pub(crate) fn paint_op(&self) -> usize {
        self.op
    }

    /// The editing frame, respecting explicit PDF/editor crops but not the page boundary.
    /// Selected handles remain reachable outside the page; body hits still use `contains`.
    pub fn frame_rect(&self) -> Option<[f64; 4]> {
        self.clips.iter().try_fold(self.rect, |rect, clip| {
            let b = clip.path.bounding_box();
            intersection(rect, [b.x0, b.y0, b.x1, b.y1])
        })
    }

    /// The transform (user space, applied after the placement) that gives the picture back its own
    /// proportions, keeping its centre and width: a raster image's are its pixels', a form's the
    /// ones it has when its placement scales both axes alike. `None` when it already has them.
    pub fn restore_proportions(&self) -> Option<[f64; 6]> {
        let (placement, own) = if self.is_form {
            (self.draw_matrix, 1.0)
        } else if self.width > 0 && self.height > 0 {
            (self.matrix, f64::from(self.width) / f64::from(self.height))
        } else {
            return None;
        };
        let [a, b, c, d, ..] = placement;
        let det = a * d - b * c;
        // The factor on the second axis that makes the sides stand in the picture's own ratio.
        let k = a.hypot(b) / (own * c.hypot(d));
        if !det.is_finite() || det == 0.0 || !k.is_finite() || k <= 0.0 || (k - 1.0).abs() < 1e-3 {
            return None;
        }
        let (xx, xy) = ((a * d - k * c * b) / det, (k - 1.0) * a * c / det);
        let (yx, yy) = ((1.0 - k) * b * d / det, (k * d * a - b * c) / det);
        let [x0, y0, x1, y1] = self.rect;
        let (x, y) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
        let t = [xx, yx, xy, yy, x - xx * x - xy * y, y - yx * x - yy * y];
        t.iter().all(|v| v.is_finite()).then_some(t)
    }

    /// Whether a user-space point belongs to the placed artwork and every active clip.
    pub fn contains(&self, point: [f64; 2]) -> bool {
        if !point.iter().all(|v| v.is_finite()) {
            return false;
        }
        let Some(bounds) = self.visible_rect else {
            return false;
        };
        if point[0] < bounds[0] || point[0] > bounds[2] || point[1] < bounds[1] || point[1] > bounds[3] {
            return false;
        }
        if !self.is_form {
            let Some(inverse) = Matrix(self.matrix).invert() else {
                return false;
            };
            let (x, y) = inverse.apply(point[0], point[1]);
            if !(0.0..=1.0).contains(&x) || !(0.0..=1.0).contains(&y) {
                return false;
            }
        }
        self.clips.iter().all(|clip| {
            let winding = clip.path.winding(Point::new(point[0], point[1]));
            if clip.even_odd { winding % 2 != 0 } else { winding != 0 }
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
struct ClipPath {
    path: Arc<BezPath>,
    even_odd: bool,
    app_crop: bool,
}

/// Image draws one page's inventory lists at most: a form drawn many times from other forms
/// would otherwise multiply a few hundred bytes into millions of records.
pub(crate) const MAX_PAGE_IMAGES: usize = 100_000;

fn too_many_images() -> EditError {
    EditError::Invalid(format!("the page draws more than {MAX_PAGE_IMAGES} images"))
}

pub(crate) fn page_of(doc: &Document, page: usize) -> Result<pdfcraft_model::Page, EditError> {
    pdfcraft_model::pages(doc).into_iter().nth(page).ok_or(EditError::NoSuchPage(page))
}

fn xobjects(doc: &Document, page: &Dict) -> Dict {
    page.get(b"Resources")
        .map(|r| doc.resolve(r))
        .and_then(|r| r.as_dict().and_then(|d| d.get(b"XObject").map(|x| doc.resolve(x)).and_then(|x| x.as_dict().cloned())))
        .unwrap_or_default()
}

const IMAGE_CENSUS_MAX_OBJECTS: usize = 100_000;
const IMAGE_CENSUS_MAX_BYTES: usize = 128 * 1024 * 1024;
const IMAGE_CENSUS_MAX_OPERATORS: usize = 5_000_000;
const IMAGE_CENSUS_MAX_VISITS: usize = 50_000;
const IMAGE_CENSUS_MAX_DEPTH: usize = 64;
const IMAGE_CENSUS_MAX_ALIASES: usize = 255;
const IMAGE_REWRITE_MAX_ENTRIES: usize = 500_000;
const IMAGE_REWRITE_MAX_CONTAINER_ENTRIES: usize = 100_000;
const IMAGE_REWRITE_MAX_KEY_BYTES: usize = 16 * 1024 * 1024;
const IMAGE_REWRITE_MAX_STAGED_OBJECTS: usize = IMAGE_CENSUS_MAX_ALIASES;

/// Separate budget for the conservative cleanup rewrite walk. It counts every array item and
/// dictionary entry inspected, including primitive values, without recursively visiting scalar
/// leaves. This work is distinct from the executable-content census budget above.
#[derive(Default)]
struct ImageRewriteBudget {
    entries: usize,
    key_bytes: usize,
}

impl ImageRewriteBudget {
    fn charge_entries(&mut self, count: usize) -> Result<(), ()> {
        if count > IMAGE_REWRITE_MAX_CONTAINER_ENTRIES {
            return Err(());
        }
        self.entries = self.entries.saturating_add(count);
        if self.entries > IMAGE_REWRITE_MAX_ENTRIES { Err(()) } else { Ok(()) }
    }

    fn charge_dict(&mut self, dict: &Dict) -> Result<(), ()> {
        self.charge_entries(dict.len())
    }

    fn charge_key_bytes(&mut self, count: usize) -> Result<(), ()> {
        self.key_bytes = self.key_bytes.saturating_add(count);
        if self.key_bytes > IMAGE_REWRITE_MAX_KEY_BYTES { Err(()) } else { Ok(()) }
    }
}

/// A full-document, bounded census of executable resource consumers. `incomplete` means a
/// conservative cleanup cannot prove that an image is unused, so callers must leave its bytes.
struct ImageUseCensus<'a> {
    doc: &'a Document,
    target: ObjRef,
    used: bool,
    incomplete: bool,
    bytes: usize,
    operators: usize,
    visits: usize,
}

impl ImageUseCensus<'_> {
    fn charge_visit(&mut self) -> bool {
        self.visits = self.visits.saturating_add(1);
        if self.visits > IMAGE_CENSUS_MAX_VISITS {
            self.incomplete = true;
            false
        } else {
            true
        }
    }

    fn charge_stream(&mut self, stream: &pdfcraft_cos::Stream) -> Option<Vec<u8>> {
        if !self.charge_visit() {
            return None;
        }
        // A tolerated prefix cannot prove nonuse. Bound allocation by the document's remaining
        // census allowance, and reject corrupt filters before any destructive cleanup is staged.
        let remaining = IMAGE_CENSUS_MAX_BYTES.saturating_sub(self.bytes);
        let data = match self.doc.with_direct_parms(stream).decoded_strict_within(remaining) {
            Ok(data) => data,
            Err(_) => {
                self.incomplete = true;
                return None;
            }
        };
        self.bytes = self.bytes.saturating_add(data.len());
        if self.bytes > IMAGE_CENSUS_MAX_BYTES {
            self.incomplete = true;
            return None;
        }
        Some(data)
    }

    fn walk_stream(&mut self, object: &Object, inherited: &Dict, depth: usize, path: &mut std::collections::HashSet<ObjRef>) {
        if self.used || self.incomplete {
            return;
        }
        if !self.charge_visit() {
            return;
        }
        if depth > IMAGE_CENSUS_MAX_DEPTH {
            self.incomplete = true;
            return;
        }
        let reference = object.as_ref();
        if reference == Some(self.target) {
            self.used = true;
            return;
        }
        if let Some(reference) = reference
            && !path.insert(reference)
        {
            // A cycle could be rendered differently under an inherited resource scope.
            self.incomplete = true;
            return;
        }
        let resolved = self.doc.resolve(object);
        let Object::Stream(stream) = &*resolved else {
            self.incomplete = true;
            return;
        };

        // Image masks and alternates are serialized image consumers even though they are not
        // reached by a `Do` of their own.
        if stream.dict.name(b"Subtype") == Some(b"Image") {
            for key in [b"SMask".as_slice(), b"Mask".as_slice()] {
                let Some(dependency) = stream.dict.get(key) else { continue };
                if dependency.as_ref() == Some(self.target) {
                    self.used = true;
                    return;
                }
                match dependency {
                    Object::Ref(_) => self.walk_stream(dependency, inherited, depth + 1, path),
                    Object::Null => {}
                    Object::Name(name) if key == b"SMask" && name == b"None" => {}
                    Object::Array(values) if key == b"Mask" && values.iter().all(|value| value.as_ref().is_none()) => {}
                    _ => self.incomplete = true,
                }
                if self.incomplete || self.used {
                    return;
                }
            }
            if let Some(alternates) = stream.dict.get(b"Alternates").map(|o| self.doc.resolve(o)) {
                let Some(items) = alternates.as_array() else {
                    self.incomplete = true;
                    return;
                };
                for item in items {
                    let item = self.doc.resolve(item);
                    let Some(image) = item.as_dict().and_then(|d| d.get(b"Image")) else {
                        self.incomplete = true;
                        return;
                    };
                    if image.as_ref() == Some(self.target) {
                        self.used = true;
                        return;
                    }
                    self.walk_stream(image, inherited, depth + 1, path);
                    if self.incomplete || self.used {
                        return;
                    }
                }
            }
            if let Some(reference) = reference {
                path.remove(&reference);
            }
            return;
        }

        let subtype = stream.dict.name(b"Subtype");
        let pattern = stream.dict.get(b"PatternType").map(|o| self.doc.resolve(o)).as_deref().and_then(Object::as_int) == Some(1);
        if subtype != Some(b"Form") && !pattern {
            self.incomplete = true;
            if let Some(reference) = reference {
                path.remove(&reference);
            }
            return;
        }
        let resources =
            stream.dict.get(b"Resources").map(|r| self.doc.resolve(r)).and_then(|r| r.as_dict().cloned()).unwrap_or_else(|| inherited.clone());
        let Some(data) = self.charge_stream(stream) else {
            if let Some(reference) = reference {
                path.remove(&reference);
            }
            return;
        };
        self.walk_content(&data, &resources, depth + 1, path);
        if let Some(reference) = reference {
            path.remove(&reference);
        }
    }

    fn walk_type3(&mut self, font: &Object, _inherited: &Dict, depth: usize, path: &mut std::collections::HashSet<ObjRef>) {
        if !self.charge_visit() {
            return;
        }
        let resolved = self.doc.resolve(font);
        let Some(dict) = resolved.as_dict() else {
            self.incomplete = true;
            return;
        };
        if dict.get(b"Subtype").map(|o| self.doc.resolve(o)).as_deref().and_then(Object::as_name) != Some(b"Type3") {
            return;
        }
        let Some(resources) = dict.get(b"Resources").map(|o| self.doc.resolve(o)).and_then(|o| o.as_dict().cloned()) else {
            // The selected font survives Form calls, but its glyphs then resolve names in the
            // text-showing Form's scope. Without tracking that graphics state, nonuse is unproven.
            self.incomplete = true;
            return;
        };
        let Some(charprocs) = dict.get(b"CharProcs").map(|o| self.doc.resolve(o)).and_then(|o| o.as_dict().cloned()) else {
            self.incomplete = true;
            return;
        };
        for (_, charproc) in charprocs.iter() {
            self.walk_charproc(charproc, &resources, depth + 1, path);
            if self.used || self.incomplete {
                return;
            }
        }
    }

    fn walk_charproc(&mut self, object: &Object, inherited: &Dict, depth: usize, path: &mut std::collections::HashSet<ObjRef>) {
        if self.used || self.incomplete {
            return;
        }
        if !self.charge_visit() {
            return;
        }
        if depth > IMAGE_CENSUS_MAX_DEPTH {
            self.incomplete = true;
            return;
        }
        let reference = object.as_ref();
        if reference.is_some_and(|r| !path.insert(r)) {
            self.incomplete = true;
            return;
        }
        let resolved = self.doc.resolve(object);
        let Object::Stream(stream) = &*resolved else {
            self.incomplete = true;
            return;
        };
        let resources =
            stream.dict.get(b"Resources").map(|o| self.doc.resolve(o)).and_then(|o| o.as_dict().cloned()).unwrap_or_else(|| inherited.clone());
        if let Some(data) = self.charge_stream(stream) {
            self.walk_content(&data, &resources, depth + 1, path);
        }
        if let Some(reference) = reference {
            path.remove(&reference);
        }
    }

    fn walk_resources_for_operator(&mut self, op: &Op, resources: &Dict, depth: usize, path: &mut std::collections::HashSet<ObjRef>) {
        if op.is("Tf") {
            let Some(name) = op.name(0) else {
                self.incomplete = true;
                return;
            };
            if let Some(fonts) = resources.get(b"Font").map(|o| self.doc.resolve(o)).and_then(|o| o.as_dict().cloned())
                && let Some(font) = fonts.get(name)
            {
                self.walk_type3(font, resources, depth + 1, path);
            }
        } else if op.is("gs") {
            let Some(name) = op.name(0) else {
                self.incomplete = true;
                return;
            };
            let states = resources.get(b"ExtGState").map(|o| self.doc.resolve(o)).and_then(|o| o.as_dict().cloned());
            let Some(state) = states.as_ref().and_then(|d| d.get(name)).map(|o| self.doc.resolve(o)) else {
                self.incomplete = true;
                return;
            };
            let Some(state_dict) = state.as_dict() else {
                self.incomplete = true;
                return;
            };
            if let Some(font_value) = state_dict.get(b"Font") {
                let font = self.doc.resolve(font_value);
                let Some(values) = font.as_array() else {
                    self.incomplete = true;
                    return;
                };
                if values.len() != 2 {
                    self.incomplete = true;
                    return;
                }
                self.walk_type3(&values[0], resources, depth + 1, path);
                if self.incomplete || self.used {
                    return;
                }
            }
            let Some(mask_value) = state_dict.get(b"SMask") else { return };
            let mask = self.doc.resolve(mask_value);
            match &*mask {
                Object::Name(name) if name == b"None" => {}
                Object::Dict(mask_dict) => {
                    let Some(group) = mask_dict.get(b"G") else {
                        self.incomplete = true;
                        return;
                    };
                    let resolved_group = self.doc.resolve(group);
                    if !matches!(&*resolved_group, Object::Stream(stream) if stream.dict.name(b"Subtype") == Some(b"Form")) {
                        self.incomplete = true;
                        return;
                    }
                    self.walk_stream(group, resources, depth + 1, path);
                }
                _ => self.incomplete = true,
            }
        } else if op.is("scn") || op.is("SCN") {
            let Some(name) = op.operands.last().and_then(Object::as_name) else { return };
            let patterns = resources.get(b"Pattern").map(|o| self.doc.resolve(o)).and_then(|o| o.as_dict().cloned());
            if let Some(pattern) = patterns.as_ref().and_then(|d| d.get(name)) {
                let resolved = self.doc.resolve(pattern);
                if let Some(dict) = resolved.as_dict() {
                    let kind = dict.get(b"PatternType").map(|o| self.doc.resolve(o));
                    match kind.as_deref().and_then(Object::as_int) {
                        Some(1) => self.walk_stream(pattern, resources, depth + 1, path),
                        Some(2) if !dict.contains(b"ExtGState") => {}
                        // A shading pattern's state can select a soft-mask Form. Unknown types
                        // are consumers too: neither case proves image nonuse.
                        _ => self.incomplete = true,
                    }
                } else {
                    self.incomplete = true;
                }
            }
        }
    }

    fn walk_content(&mut self, data: &[u8], resources: &Dict, depth: usize, path: &mut std::collections::HashSet<ObjRef>) {
        self.walk_parsed(parse(data), resources, depth, path);
    }

    fn walk_parsed(&mut self, parsed: pdfcraft_content::Parsed, resources: &Dict, depth: usize, path: &mut std::collections::HashSet<ObjRef>) {
        if self.used || self.incomplete {
            return;
        }
        if depth > IMAGE_CENSUS_MAX_DEPTH {
            self.incomplete = true;
            return;
        }
        self.operators = self.operators.saturating_add(parsed.ops.len());
        if parsed.skipped != 0 || self.operators > IMAGE_CENSUS_MAX_OPERATORS {
            self.incomplete = true;
            return;
        }
        for op in &parsed.ops {
            self.walk_resources_for_operator(op, resources, depth, path);
            if self.incomplete || self.used {
                return;
            }
            if !op.is("Do") {
                continue;
            }
            let Some(name) = op.name(0) else {
                self.incomplete = true;
                return;
            };
            let Some(xobjects) = resources.get(b"XObject").map(|o| self.doc.resolve(o)).and_then(|o| o.as_dict().cloned()) else {
                self.incomplete = true;
                return;
            };
            let Some(xobject) = xobjects.get(name) else {
                self.incomplete = true;
                return;
            };
            if xobject.as_ref() == Some(self.target) {
                self.used = true;
                return;
            }
            self.walk_stream(xobject, resources, depth + 1, path);
            if self.incomplete || self.used {
                return;
            }
        }
    }

    fn walk_annotation(&mut self, annotation: &Dict, resources: &Dict, path: &mut std::collections::HashSet<ObjRef>) {
        if let Some(ap) = annotation.get(b"AP") {
            self.walk_appearances(ap, resources, 0, path);
        }
        if let Some(mk) = annotation.get(b"MK").map(|o| self.doc.resolve(o)) {
            if let Some(characteristics) = mk.as_dict() {
                // Button icons are Form consumers independently of the /AP states.
                for key in [b"I".as_slice(), b"RI", b"IX"] {
                    if let Some(icon) = characteristics.get(key) {
                        self.walk_stream(icon, resources, 0, path);
                    }
                }
            } else if !matches!(&*mk, Object::Null) {
                self.incomplete = true;
            }
        }
    }

    fn walk_appearances(&mut self, object: &Object, resources: &Dict, depth: usize, path: &mut std::collections::HashSet<ObjRef>) {
        if self.used || self.incomplete {
            return;
        }
        if !self.charge_visit() {
            return;
        }
        if depth > IMAGE_CENSUS_MAX_DEPTH {
            self.incomplete = true;
            return;
        }
        let reference = object.as_ref();
        match &*self.doc.resolve(object) {
            Object::Stream(_) => self.walk_stream(object, resources, depth + 1, path),
            Object::Dict(dict) => {
                if let Some(reference) = reference
                    && !path.insert(reference)
                {
                    self.incomplete = true;
                    return;
                }
                if dict.contains(b"Resources") {
                    self.incomplete = true;
                    return;
                }
                for (_, value) in dict.iter() {
                    self.walk_appearances(value, resources, depth + 1, path);
                    if self.incomplete || self.used {
                        return;
                    }
                }
                if let Some(reference) = reference {
                    path.remove(&reference);
                }
            }
            Object::Array(values) => {
                if let Some(reference) = reference
                    && !path.insert(reference)
                {
                    self.incomplete = true;
                    return;
                }
                for value in values {
                    self.walk_appearances(value, resources, depth + 1, path);
                    if self.incomplete || self.used {
                        return;
                    }
                }
                if let Some(reference) = reference {
                    path.remove(&reference);
                }
            }
            _ => {}
        }
    }
}

/// Remove a deleted/replaced image from every resource dictionary only after a bounded census
/// proves no page, Form, Type3 glyph, soft mask, tiling pattern, or annotation appearance uses it.
/// Any unsupported or malformed consumer preserves the image and still lets the edit succeed.
fn prune_unused_image(doc: &mut Document, target: ObjRef) {
    let object_count = doc.scan_objects_checked().take(IMAGE_CENSUS_MAX_OBJECTS + 1).count();
    if object_count > IMAGE_CENSUS_MAX_OBJECTS {
        return;
    }
    let mut census = ImageUseCensus { doc, target, used: false, incomplete: false, bytes: 0, operators: 0, visits: 0 };
    let mut path = std::collections::HashSet::new();
    let pages = pdfcraft_model::pages(doc);
    if pages.len() > IMAGE_CENSUS_MAX_OBJECTS {
        return;
    }
    for page in &pages {
        let resources = match page.dict.get(b"Resources") {
            None => Dict::new(),
            Some(value) => {
                let resolved = doc.resolve(value);
                let Some(resources) = resolved.as_dict().cloned() else {
                    census.incomplete = true;
                    break;
                };
                resources
            }
        };
        let contents_object = page.dict.get(b"Contents").map(|value| doc.resolve(value));
        let contents: &[Object] = match contents_object.as_deref() {
            None => &[],
            Some(Object::Array(items)) => items,
            Some(value) => std::slice::from_ref(value),
        };
        if contents.len() > IMAGE_CENSUS_MAX_VISITS {
            census.incomplete = true;
            break;
        }
        let mut content_data = Vec::with_capacity(contents.len());
        for content in contents {
            let resolved = doc.resolve(content);
            let Object::Stream(stream) = &*resolved else {
                census.incomplete = true;
                break;
            };
            if let Some(data) = census.charge_stream(stream) {
                content_data.push(data);
            }
            if census.incomplete {
                break;
            }
        }
        if !census.incomplete {
            census.walk_parsed(Pieces::join(&content_data).parse(), &resources, 0, &mut path);
        }
        let annots = page.dict.get(b"Annots").map(|o| doc.resolve(o));
        if let Some(annots) = annots {
            let Some(items) = annots.as_array() else {
                census.incomplete = true;
                break;
            };
            if items.len() > IMAGE_CENSUS_MAX_OBJECTS {
                census.incomplete = true;
                break;
            }
            for item in items {
                if !census.charge_visit() {
                    break;
                }
                let resolved = doc.resolve(item);
                let Some(annotation) = resolved.as_dict() else { continue };
                census.walk_annotation(annotation, &resources, &mut path);
                if census.incomplete || census.used {
                    break;
                }
            }
        }
        if census.incomplete || census.used {
            break;
        }
    }
    if census.used || census.incomplete {
        return;
    }

    // Unknown stream types carrying their own resource namespace could also consume XObjects.
    let checked: Vec<_> = doc.scan_objects_checked().collect();
    if checked.len() > IMAGE_CENSUS_MAX_OBJECTS || checked.iter().any(|(_, item)| item.is_err()) {
        return;
    }
    if checked.iter().any(|(_, item)| {
        item.as_ref().ok().is_some_and(|o| matches!(o.as_ref(), Object::Stream(s) if s.dict.contains(b"Resources") && s.dict.name(b"Subtype") != Some(b"Form") && s.dict.int(b"PatternType") != Some(1)))
    }) {
        return;
    }

    let mut staged = std::collections::HashMap::new();
    let mut indirect_xobject_dicts = std::collections::HashSet::new();
    let mut indirect_alternate_arrays = std::collections::HashSet::new();
    let mut aliases = 0usize;
    let mut rewrite_budget = ImageRewriteBudget::default();
    for (reference, item) in checked {
        let Ok(object) = item else { return };
        let mut object = (*object).clone();
        let mappings_changed = match prune_xobject_mappings(&mut object, target, &mut indirect_xobject_dicts, &mut aliases, 0, &mut rewrite_budget) {
            Ok(changed) => changed,
            Err(()) => return,
        };
        let dependencies_changed =
            match prune_image_dependencies(&mut object, doc, target, &mut indirect_alternate_arrays, &mut aliases, 0, &mut rewrite_budget) {
                Ok(changed) => changed,
                Err(()) => return,
            };
        if mappings_changed || dependencies_changed {
            if aliases > IMAGE_CENSUS_MAX_ALIASES || staged.len() >= IMAGE_REWRITE_MAX_STAGED_OBJECTS {
                return;
            }
            staged.insert(reference, object);
        }
    }
    for reference in indirect_xobject_dicts {
        let was_staged = staged.contains_key(&reference);
        let mut object = staged.remove(&reference).unwrap_or_else(|| (*doc.get(reference)).clone());
        let changed = match remove_target_aliases(object.as_dict_mut(), target, &mut aliases, &mut rewrite_budget) {
            Ok(changed) => changed,
            Err(()) => return,
        };
        if changed || was_staged {
            if aliases > IMAGE_CENSUS_MAX_ALIASES || (!was_staged && staged.len() >= IMAGE_REWRITE_MAX_STAGED_OBJECTS) {
                return;
            }
            staged.insert(reference, object);
        }
    }
    for reference in indirect_alternate_arrays {
        let was_staged = staged.contains_key(&reference);
        let mut object = staged.remove(&reference).unwrap_or_else(|| (*doc.get(reference)).clone());
        let changed = match remove_target_alternate_entries(&mut object, doc, target, &mut aliases, &mut rewrite_budget) {
            Ok(changed) => changed,
            Err(()) => return,
        };
        if changed {
            if aliases > IMAGE_CENSUS_MAX_ALIASES || (!was_staged && staged.len() >= IMAGE_REWRITE_MAX_STAGED_OBJECTS) {
                return;
            }
            staged.insert(reference, object);
        } else if !matches!(&object, Object::Array(_)) {
            // An indirect `/Alternates` value that is not an array is malformed. Since the
            // census cannot establish whether it retains the target, preserve the whole edit.
            return;
        } else if was_staged {
            staged.insert(reference, object);
        }
    }
    for (reference, object) in staged {
        doc.set(reference, object);
    }
}

fn remove_target_aliases(dict: Option<&mut Dict>, target: ObjRef, aliases: &mut usize, budget: &mut ImageRewriteBudget) -> Result<bool, ()> {
    let Some(dict) = dict else { return Ok(false) };
    budget.charge_dict(dict)?;
    let mut names = Vec::new();
    for (name, value) in dict.iter() {
        budget.charge_key_bytes(name.len())?;
        if value.as_ref() == Some(target) {
            if aliases.saturating_add(names.len()) >= IMAGE_CENSUS_MAX_ALIASES {
                return Err(());
            }
            names.push(name.clone());
        }
    }
    for name in &names {
        dict.remove(name);
    }
    *aliases = aliases.saturating_add(names.len());
    Ok(!names.is_empty())
}

fn prune_xobject_mappings(
    object: &mut Object,
    target: ObjRef,
    indirect: &mut std::collections::HashSet<ObjRef>,
    aliases: &mut usize,
    depth: usize,
    budget: &mut ImageRewriteBudget,
) -> Result<bool, ()> {
    if depth > IMAGE_CENSUS_MAX_DEPTH {
        return Err(());
    }
    let mut changed = false;
    match object {
        Object::Array(values) => {
            budget.charge_entries(values.len())?;
            for value in values.iter_mut().filter(|value| is_container(value)) {
                changed |= prune_xobject_mappings(value, target, indirect, aliases, depth + 1, budget)?;
            }
        }
        Object::Dict(dict) | Object::Stream(pdfcraft_cos::Stream { dict, .. }) => {
            if let Some(xobjects) = dict.get_mut(b"XObject") {
                match xobjects {
                    Object::Ref(reference) => {
                        indirect.insert(*reference);
                    }
                    Object::Dict(mappings) => changed |= remove_target_aliases(Some(mappings), target, aliases, budget)?,
                    _ => {}
                }
            }
            let mut keys = Vec::new();
            budget.charge_dict(dict)?;
            for (key, value) in dict.iter() {
                budget.charge_key_bytes(key.len())?;
                if is_container(value) {
                    keys.push(key.clone());
                }
            }
            for key in keys {
                if let Some(value) = dict.get_mut(&key) {
                    changed |= prune_xobject_mappings(value, target, indirect, aliases, depth + 1, budget)?;
                }
            }
        }
        _ => {}
    }
    Ok(changed)
}

fn contains_target_ref(object: &Object, target: ObjRef, depth: usize, budget: &mut ImageRewriteBudget) -> Result<bool, ()> {
    if depth > IMAGE_CENSUS_MAX_DEPTH {
        return Err(());
    }
    match object {
        Object::Ref(reference) => Ok(*reference == target),
        Object::Array(values) => {
            budget.charge_entries(values.len())?;
            for value in values.iter().filter(|value| matches!(value, Object::Array(_))) {
                if contains_target_ref(value, target, depth + 1, budget)? {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        _ => Ok(false),
    }
}

fn alternate_uses_target(object: &Object, doc: &Document, target: ObjRef) -> bool {
    doc.resolve(object).as_dict().and_then(|dict| dict.get(b"Image")).is_some_and(|image| image.as_ref() == Some(target))
}

fn remove_target_alternate_entries(
    object: &mut Object,
    doc: &Document,
    target: ObjRef,
    aliases: &mut usize,
    budget: &mut ImageRewriteBudget,
) -> Result<bool, ()> {
    let Object::Array(entries) = object else { return Ok(false) };
    budget.charge_entries(entries.len())?;
    let mut retained = Vec::new();
    let mut removed = 0;
    for entry in entries.iter() {
        if alternate_uses_target(entry, doc, target) {
            if aliases.saturating_add(removed) >= IMAGE_CENSUS_MAX_ALIASES {
                return Err(());
            }
            removed += 1;
        } else {
            retained.push(entry.clone());
        }
    }
    if removed != 0 {
        *entries = retained;
        *aliases = aliases.saturating_add(removed);
    }
    Ok(removed != 0)
}

/// Remove dependencies on an image only after the document census proves no active consumer
/// uses it. The dependent image is left in place, but its stale optional mask/alternate edge is
/// removed so full-save garbage collection can release the target bytes.
fn prune_image_dependencies(
    object: &mut Object,
    doc: &Document,
    target: ObjRef,
    indirect_alternate_arrays: &mut std::collections::HashSet<ObjRef>,
    aliases: &mut usize,
    depth: usize,
    budget: &mut ImageRewriteBudget,
) -> Result<bool, ()> {
    if depth > IMAGE_CENSUS_MAX_DEPTH {
        return Err(());
    }
    let mut changed = false;
    match object {
        Object::Array(values) => {
            budget.charge_entries(values.len())?;
            for value in values.iter_mut().filter(|value| is_container(value)) {
                changed |= prune_image_dependencies(value, doc, target, indirect_alternate_arrays, aliases, depth + 1, budget)?;
            }
        }
        Object::Dict(dict) | Object::Stream(pdfcraft_cos::Stream { dict, .. }) => {
            if dict.name(b"Subtype") == Some(b"Image") {
                for key in [b"SMask".as_slice(), b"Mask".as_slice()] {
                    let contains_target =
                        if let Some(value) = dict.get(key) { contains_target_ref(value, target, depth + 1, budget)? } else { false };
                    if contains_target {
                        if aliases.saturating_add(1) > IMAGE_CENSUS_MAX_ALIASES {
                            return Err(());
                        }
                        dict.remove(key);
                        *aliases = aliases.saturating_add(1);
                        changed = true;
                    }
                }
                match dict.get(b"Alternates") {
                    Some(Object::Array(_)) => {
                        let Some(Object::Array(entries)) = dict.get_mut(b"Alternates") else { return Err(()) };
                        budget.charge_entries(entries.len())?;
                        let mut retained = Vec::new();
                        let mut removed = 0;
                        for entry in entries.iter() {
                            if alternate_uses_target(entry, doc, target) {
                                if aliases.saturating_add(removed) >= IMAGE_CENSUS_MAX_ALIASES {
                                    return Err(());
                                }
                                removed += 1;
                            } else {
                                retained.push(entry.clone());
                            }
                        }
                        if removed != 0 {
                            *entries = retained;
                            *aliases = aliases.saturating_add(removed);
                            changed = true;
                        }
                    }
                    Some(Object::Ref(reference)) => {
                        indirect_alternate_arrays.insert(*reference);
                    }
                    _ => {}
                }
            }
            let mut keys = Vec::new();
            budget.charge_dict(dict)?;
            for (key, value) in dict.iter() {
                budget.charge_key_bytes(key.len())?;
                if is_container(value) {
                    keys.push(key.clone());
                }
            }
            for key in keys {
                if let Some(value) = dict.get_mut(&key) {
                    changed |= prune_image_dependencies(value, doc, target, indirect_alternate_arrays, aliases, depth + 1, budget)?;
                }
            }
        }
        _ => {}
    }
    Ok(changed)
}

fn is_container(object: &Object) -> bool {
    matches!(object, Object::Array(_) | Object::Dict(_) | Object::Stream(_))
}

fn intersection(a: [f64; 4], b: [f64; 4]) -> Option<[f64; 4]> {
    let r = [a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])];
    (r.iter().all(|v| v.is_finite()) && r[2] > r[0] && r[3] > r[1]).then_some(r)
}

#[derive(Clone)]
struct Placement {
    matrix: Matrix,
    clip: [f64; 4],
    clips: Vec<ClipPath>,
}

/// Path coordinates are transformed when constructed; q/Q save clips, not the current path.
struct ImageState {
    placement: Placement,
    stack: Vec<Placement>,
    path: BezPath,
    subpath_start: Option<Point>,
    pending_clip: Option<bool>,
    app_crop: bool,
}

impl ImageState {
    fn new(matrix: Matrix, clip: [f64; 4], clips: Vec<ClipPath>) -> Self {
        Self {
            placement: Placement { matrix, clip, clips },
            stack: Vec::new(),
            path: BezPath::new(),
            subpath_start: None,
            pending_clip: None,
            app_crop: false,
        }
    }

    fn current_point(&self) -> Option<Point> {
        match self.path.elements().last() {
            Some(kurbo::PathEl::MoveTo(p) | kurbo::PathEl::LineTo(p)) => Some(*p),
            Some(kurbo::PathEl::QuadTo(_, p2) | kurbo::PathEl::CurveTo(_, _, p2)) => Some(*p2),
            Some(kurbo::PathEl::ClosePath) => self.subpath_start,
            None => None,
        }
    }

    fn has_current_point(&self) -> bool {
        self.current_point().is_some()
    }

    fn point(&self, x: f64, y: f64) -> Option<Point> {
        let (x, y) = self.placement.matrix.apply(x, y);
        if x.is_finite() && y.is_finite() { Some(Point::new(x, y)) } else { None }
    }

    fn apply(&mut self, op: &Op) -> Result<(), EditError> {
        if matches!(op.op.as_slice(), b"cm" | b"m" | b"l" | b"c" | b"v" | b"y" | b"re")
            && op.operands.iter().any(|v| v.as_f64().is_some_and(|v| !v.is_finite() || v.abs() > 1e12))
        {
            return Err(EditError::Invalid("the image path contains invalid coordinates".into()));
        }
        if self.path.elements().len() > 16384 || self.stack.len() > 4096 || self.placement.clips.len() > 256 {
            return Err(EditError::Invalid("the image clip or graphics state exceeds its complexity budget".into()));
        }
        match op.op.as_slice() {
            b"q" => self.stack.push(self.placement.clone()),
            b"Q" => {
                if let Some(saved) = self.stack.pop() {
                    self.placement = saved;
                }
            }
            b"cm" => {
                if let Some(m) = op.nums::<6>() {
                    let next_mat = Matrix(m).then(&self.placement.matrix);
                    if next_mat.0.iter().all(|v| v.is_finite()) {
                        self.placement.matrix = next_mat;
                    }
                }
            }
            b"m" => {
                if let Some([x, y]) = op.nums::<2>()
                    && let Some(p) = self.point(x, y)
                {
                    self.subpath_start = Some(p);
                    self.path.move_to(p);
                }
            }
            b"l" => {
                // A segment before any m (or re) has no subpath to extend: BezPath's line_to and
                // friends panic on an empty path by contract, so the segment is skipped, as the
                // renderer, MuPDF and pdftotext do (#3581).
                if let Some([x, y]) = op.nums::<2>()
                    && self.has_current_point()
                    && let Some(p) = self.point(x, y)
                {
                    self.path.line_to(p);
                }
            }
            b"c" => {
                if let Some([x1, y1, x2, y2, x3, y3]) = op.nums::<6>()
                    && self.has_current_point()
                    && let (Some(p1), Some(p2), Some(p3)) = (self.point(x1, y1), self.point(x2, y2), self.point(x3, y3))
                {
                    self.path.curve_to(p1, p2, p3);
                }
            }
            b"v" => {
                if let Some([x1, y1, x2, y2]) = op.nums::<4>()
                    && self.has_current_point()
                    && let (Some(p1), Some(p2)) = (self.point(x1, y1), self.point(x2, y2))
                    && let Some(current) = self.current_point()
                {
                    self.path.curve_to(current, p1, p2);
                }
            }
            b"y" => {
                if let Some([x1, y1, x2, y2]) = op.nums::<4>()
                    && self.has_current_point()
                    && let (Some(p1), Some(end)) = (self.point(x1, y1), self.point(x2, y2))
                {
                    self.path.curve_to(p1, end, end);
                }
            }
            b"h" => {
                // ClosePath with no subpath panics by the same contract (#3581).
                if self.has_current_point() {
                    self.path.close_path();
                }
            }
            b"re" => {
                if let Some([x, y, w, h]) = op.nums::<4>()
                    && let (Some(p0), Some(p1), Some(p2), Some(p3)) =
                        (self.point(x, y), self.point(x + w, y), self.point(x + w, y + h), self.point(x, y + h))
                {
                    self.subpath_start = Some(p0);
                    self.path.move_to(p0);
                    self.path.line_to(p1);
                    self.path.line_to(p2);
                    self.path.line_to(p3);
                    self.path.close_path();
                }
            }
            b"MP" if op.name(0) == Some(b"PdfCraftImageCrop") => self.app_crop = true,
            b"W" => self.pending_clip = Some(false),
            b"W*" => self.pending_clip = Some(true),
            b"n" | b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" => {
                if let Some(even_odd) = self.pending_clip.take() {
                    // Filling/clipping implicitly closes open subpaths. BezPath's winding
                    // follows the same rule, and its bounds use cubic extrema, not controls.
                    let bounds = self.path.bounding_box();
                    self.placement.clip = intersection(self.placement.clip, [bounds.x0, bounds.y0, bounds.x1, bounds.y1]).unwrap_or([0.0; 4]);
                    self.placement.clips.push(ClipPath { path: Arc::new(std::mem::take(&mut self.path)), even_odd, app_crop: self.app_crop });
                }
                self.path = BezPath::new();
                self.subpath_start = None;
                self.app_crop = false;
            }
            _ => {}
        }
        Ok(())
    }
}

/// The images and Form artwork page `page` (0-based) draws, in drawing order.
/// Forms stay intact: no traversal or rewriting of their internal objects is needed.
pub fn page_images(doc: &Document, page: usize) -> Result<Vec<PageImage>, EditError> {
    let p = page_of(doc, page)?;
    let xo = xobjects(doc, &p.dict);
    let mut out = Vec::new();
    // The streams are one stream in pieces, so the graphics state and operators carry over.
    let mut state = ImageState::new(Matrix::IDENTITY, p.crop(doc), Vec::new());
    let pieces = joined(&content_streams(doc, &p.dict)?);
    for (i, op) in pieces.parse().ops.iter().enumerate() {
        state.apply(op)?;
        let ctm = state.placement.matrix;
        if op.is("Do") {
            let Some(name) = op.name(0) else { continue };
            let Some(resource) = xo.get(name) else { continue };
            let obj = doc.resolve(resource);
            let Object::Stream(s) = &*obj else { continue };
            let is_form = crate::ungroup::is_name(doc, &s.dict, b"Subtype", b"Form");
            let (matrix, bounds) = if is_form {
                let Some(bounds) = s.dict.get(b"BBox").map(|v| doc.resolve(v)).and_then(|v| {
                    v.as_array().and_then(|a| {
                        if a.len() != 4 {
                            return None;
                        }
                        let mut b = [0.0_f64; 4];
                        for (n, v) in b.iter_mut().zip(a) {
                            *n = v.as_f64()?;
                        }
                        // Any two opposite corners name the box (ISO 32000-2 §7.9.5).
                        Some([b[0].min(b[2]), b[1].min(b[3]), b[0].max(b[2]), b[1].max(b[3])])
                    })
                }) else {
                    continue;
                };
                let matrix = match s.dict.get(b"Matrix") {
                    Some(v) => {
                        let v = doc.resolve(v);
                        let Some(m) = v.as_array().and_then(|a| Matrix::from_operands(a)) else { continue };
                        m
                    }
                    None => Matrix::IDENTITY,
                };
                (matrix.then(&ctm), bounds)
            } else if crate::ungroup::is_name(doc, &s.dict, b"Subtype", b"Image") {
                (ctm, [0.0, 0.0, 1.0, 1.0])
            } else {
                continue;
            };

            let rect = matrix.bbox(bounds);
            if !bounds.iter().chain(matrix.0.iter()).chain(rect.iter()).all(|v| v.is_finite())
                || bounds[2] <= bounds[0]
                || bounds[3] <= bounds[1]
                || rect[2] <= rect[0]
                || rect[3] <= rect[1]
            {
                continue;
            }
            if out.len() >= MAX_PAGE_IMAGES {
                return Err(too_many_images());
            }
            out.push(PageImage {
                rect,
                visible_rect: intersection(rect, state.placement.clip),
                clip_rect: Some(state.placement.clip),
                matrix: matrix.0,
                name: String::from_utf8_lossy(name).into_owned(),
                object: resource.as_ref(),
                is_form,
                width: if is_form { 0 } else { pixels(doc, &s.dict, b"Width") },
                height: if is_form { 0 } else { pixels(doc, &s.dict, b"Height") },
                stream: pieces.piece_of(op.span.start),
                op: i,
                draw_matrix: ctm.0,
                clips: state.placement.clips.clone(),
            });
        }
    }
    Ok(out)
}

/// An image's `/Width` or `/Height` (`key`) in pixels, written directly or given by reference
/// (ISO 32000-2 §7.3.10): 0 when it isn't a non-negative integer, `u32::MAX` past that.
fn pixels(doc: &Document, d: &Dict, key: &[u8]) -> u32 {
    u32::try_from(crate::ungroup::int_of(doc, d, key).unwrap_or(0).max(0)).unwrap_or(u32::MAX)
}

/// The images page `page` (0-based) shows, in drawing order, including those drawn inside form
/// XObjects (Export to Word, HTML and RTF). Read-only: indexes into this list are not
/// [`page_images`] indexes, so they can't be passed to [`change_image`].
pub fn reading_images(doc: &Document, page: usize) -> Result<Vec<PageImage>, EditError> {
    /// The CTM and `q` stack carry from one page stream to the next (§7.8.2); a form starts
    /// its own.
    /// The forms being read (cycle guard) and how many were entered (the page's budget).
    struct Forms {
        path: Vec<ObjRef>,
        budget: crate::text::FormBudget,
    }
    fn walk(
        doc: &Document,
        ops: &[Op],
        resources: &Dict,
        st: &mut ImageState,
        page_do: &dyn Fn(usize, &Op) -> (usize, usize),
        forms: &mut Forms,
        out: &mut Vec<PageImage>,
    ) -> Result<(), EditError> {
        let mut held = None;
        let xo = crate::text::resource_dict(doc, resources, b"XObject", &mut held);
        for (i, op) in ops.iter().enumerate() {
            st.apply(op)?;
            let ctm = st.placement.matrix;
            if op.is("Do") {
                let Some(name) = op.name(0) else { continue };
                let drawn = xo.and_then(|xo| xo.get(name));
                if let Some(form) = crate::text::form_call(doc, resources, name, ctm, &forms.path, &mut forms.budget) {
                    if let Some(r) = form.obj {
                        forms.path.push(r);
                    }
                    let bbox =
                        drawn.map(|o| doc.resolve(o)).and_then(|o| o.as_dict().and_then(|d| d.get(b"BBox")).map(|b| doc.resolve(b))).and_then(|b| {
                            let a = b.as_array()?;
                            let [x0, y0, x1, y1] = a.as_slice() else { return None };
                            Some([doc.resolve(x0).as_f64()?, doc.resolve(y0).as_f64()?, doc.resolve(x1).as_f64()?, doc.resolve(y1).as_f64()?])
                        });
                    let bounds = bbox.map(|b| form.ctm.bbox(b));
                    let clip = bounds.map_or(st.placement.clip, |b| intersection(st.placement.clip, b).unwrap_or([0.0; 4]));
                    let mut inner = ImageState::new(form.ctm, clip, st.placement.clips.clone());
                    if let Some([x0, y0, x1, y1]) = bbox {
                        // A rotated or sheared BBox clips to its quadrilateral, not its bounding rectangle.
                        // Keep every ancestor clip too: the next nested Form inherits this exact shape.
                        let (Some(p0), Some(p1), Some(p2), Some(p3)) =
                            (inner.point(x0, y0), inner.point(x1, y0), inner.point(x1, y1), inner.point(x0, y1))
                        else {
                            return Err(EditError::Invalid("the Form BBox contains invalid coordinates".into()));
                        };
                        let mut path = BezPath::new();
                        path.move_to(p0);
                        path.line_to(p1);
                        path.line_to(p2);
                        path.line_to(p3);
                        path.close_path();
                        inner.placement.clips.push(ClipPath { path: Arc::new(path), even_odd: false, app_crop: false });
                    }
                    let drawn_by = page_do(i, op);
                    walk(doc, &parse(&form.data).ops, form.resources(resources), &mut inner, &|_, _| drawn_by, forms, out)?;
                    if form.obj.is_some() {
                        forms.path.pop();
                    }
                    continue;
                }
                let Some(r) = drawn.and_then(Object::as_ref) else { continue };
                let obj = doc.get(r);
                let Object::Stream(s) = &*obj else { continue };
                if !crate::ungroup::is_name(doc, &s.dict, b"Subtype", b"Image") {
                    continue;
                }
                if out.len() >= MAX_PAGE_IMAGES {
                    return Err(too_many_images());
                }
                let (stream, op) = page_do(i, op);
                out.push(PageImage {
                    rect: ctm.bbox([0.0, 0.0, 1.0, 1.0]),
                    visible_rect: intersection(ctm.bbox([0.0, 0.0, 1.0, 1.0]), st.placement.clip),
                    clip_rect: Some(st.placement.clip),
                    matrix: ctm.0,
                    name: String::from_utf8_lossy(name).into_owned(),
                    object: Some(r),
                    is_form: false,
                    width: pixels(doc, &s.dict, b"Width"),
                    height: pixels(doc, &s.dict, b"Height"),
                    stream,
                    op,
                    draw_matrix: ctm.0,
                    clips: st.placement.clips.clone(),
                });
            }
        }
        Ok(())
    }
    let p = page_of(doc, page)?;
    let res = p.dict.get(b"Resources").map(|r| doc.resolve(r)).and_then(|r| r.as_dict().cloned()).unwrap_or_default();
    let mut out = Vec::new();
    let mut st = ImageState::new(Matrix::IDENTITY, p.crop(doc), Vec::new());
    let mut decode = pdfcraft_cos::DecodeBudget::page();
    let pieces = joined(&crate::text::content_streams_within(doc, &p.dict, &mut decode)?);
    let mut forms = Forms { path: Vec::new(), budget: crate::text::FormBudget::new(decode) };
    walk(doc, &pieces.parse().ops, &res, &mut st, &|i, op| (pieces.piece_of(op.span.start), i), &mut forms, &mut out)?;
    Ok(out)
}

/// The four stacking order arrangements.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArrangeOrder {
    BringToFront,
    SendToBack,
    BringForward,
    SendBackward,
}

/// What to do with an image.
#[derive(Clone, Debug, PartialEq)]
pub enum ImageChange {
    /// Apply a user-space transform after its placement (move, resize, rotate, flip).
    Transform([f64; 6]),
    /// Show only this part of it (a box in user space): a clipping path around the drawing,
    /// inside its own scope so a later move or resize carries it along. The pixels stay where
    /// they are; nothing is scaled.
    Crop([f64; 4]),
    /// Draw this image XObject instead, in the same place.
    Replace(ObjRef),
    Delete,
    /// Change the stacking order.
    Arrange(ArrangeOrder),
    /// Remove any private crop on the image.
    RemoveCrop,
    /// Grouped Form artwork only: draw the form's content in place of its `Do`, so its text and
    /// pictures become the page's own and can be edited one by one (#2964).
    Ungroup,
    /// Draw it at this opacity, 0 (transparent) to 1 (opaque), see [`crate::image_opacities`].
    Opacity(f64),
}

/// The user-space transform that maps box `from` onto box `to` (move and resize).
pub fn rect_to_rect(from: [f64; 4], to: [f64; 4]) -> [f64; 6] {
    let (fw, fh) = ((from[2] - from[0]).max(1e-6), (from[3] - from[1]).max(1e-6));
    let (sx, sy) = ((to[2] - to[0]) / fw, (to[3] - to[1]) / fh);
    [sx, 0.0, 0.0, sy, to[0] - from[0] * sx, to[1] - from[1] * sy]
}

/// Turn the image a quarter turn clockwise (`quarters` = 1, 2, 3) about its centre, or flip it.
pub fn turn_about_centre(rect: [f64; 4], quarters: i32, flip_h: bool, flip_v: bool) -> [f64; 6] {
    let (cx, cy) = ((rect[0] + rect[2]) / 2.0, (rect[1] + rect[3]) / 2.0);
    let (a, b, c, d) = match quarters.rem_euclid(4) {
        1 => (0.0, -1.0, 1.0, 0.0),
        2 => (-1.0, 0.0, 0.0, -1.0),
        3 => (0.0, 1.0, -1.0, 0.0),
        _ => (1.0, 0.0, 0.0, 1.0),
    };
    let (fx, fy) = (if flip_h { -1.0 } else { 1.0 }, if flip_v { -1.0 } else { 1.0 });
    let (a, b, c, d) = (a * fx, b * fy, c * fx, d * fy);
    // Translate the centre to the origin, turn, translate back.
    [a, b, c, d, cx - a * cx - c * cy, cy - b * cx - d * cy]
}

/// Turn the image `degrees` clockwise (as drawn, whatever the page's `/Rotate`) about the centre
/// of `rect`. `None` for a non-finite angle; whole turns of 360 are the identity.
pub fn turn_by_degrees(rect: [f64; 4], degrees: f64) -> Option<[f64; 6]> {
    if !degrees.is_finite() {
        return None;
    }
    let (cx, cy) = ((rect[0] + rect[2]) / 2.0, (rect[1] + rect[3]) / 2.0);
    let t = (degrees % 360.0).to_radians();
    let (s, c) = t.sin_cos();
    // Clockwise in a y-up space: (x, y) -> (x cos t + y sin t, -x sin t + y cos t).
    let (a, b, cc, d) = (c, -s, s, c);
    Some([a, b, cc, d, cx - a * cx - cc * cy, cy - b * cx - d * cy])
}

/// The `q cm … Q` whose only content after its `cm` is `start..=end` (a `Do`, or a balanced
/// `q … Q` scope), with the index and value of that `cm`. Another transform of the same
/// placement is folded into it, so repeated moves and resizes don't nest one more `q` each.
/// None when its `Q` is at or past `hidden` ([`crate::text::first_op_after_damage`]): a stream
/// between that wasn't read may draw in that `cm` too.
fn enclosing_transform(ops: &[Op], start: usize, end: usize, hidden: usize) -> Option<(usize, Matrix)> {
    let at = start.checked_sub(1)?;
    let cm = ops.get(at)?;
    if !ops.get(at.checked_sub(1)?)?.is("q") || !ops.get(end.checked_add(1)?)?.is("Q") || !cm.is("cm") || cm.operands.len() != 6 {
        return None;
    }
    if end.checked_add(1)? >= hidden {
        return None;
    }
    let m = Matrix(cm.nums::<6>()?);
    m.0.iter().all(|v| v.is_finite()).then_some((at, m))
}

pub(crate) fn is_entire_page_wrapped(ops: &[Op]) -> bool {
    if ops.len() < 2 || !ops.first().is_some_and(|o| o.is("q")) || !ops.last().is_some_and(|o| o.is("Q")) {
        return false;
    }
    let mut depth: usize = 0;
    for (i, op) in ops.iter().enumerate() {
        if op.is("q") {
            depth = depth.saturating_add(1);
        } else if op.is("Q") {
            if depth == 1 && i < ops.len().saturating_sub(1) {
                return false;
            }
            depth = depth.saturating_sub(1);
        }
    }
    depth == 0
}

/// The end (exclusive) of the sequence opened at `i`: just past the `close` that matches it,
/// counting the nested `opens`, or `end` when it never closes.
fn sequence_end(ops: &[Op], i: usize, end: usize, opens: &[&str], close: &str) -> usize {
    let mut depth: usize = 1;
    for (j, op) in ops.iter().enumerate().take(end).skip(i.saturating_add(1)) {
        if opens.iter().any(|o| op.is(o)) {
            depth = depth.saturating_add(1);
        } else if op.is(close) {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return j.saturating_add(1);
            }
        }
    }
    end
}

/// The stacking units of `ops[scan_start..scan_end]` that Arrange moves past one another, in
/// paint order: a `q … Q`, `BT … ET` or marked-content sequence up to its matching close (or the
/// end of the scan), a single `Do`, `sh` or inline image, or a run of other operators that ends
/// at a path-painting operator or before the next unit. Units that paint nothing are left out.
pub(crate) fn content_units(ops: &[Op], scan_start: usize, scan_end: usize) -> Vec<std::ops::Range<usize>> {
    let mut units = Vec::new();
    let mut i = scan_start;
    while i < scan_end {
        let Some(op) = ops.get(i) else { break };
        let j = if op.is("BDC") || op.is("BMC") {
            // A marked-content sequence is one unit up to its matching EMC (#3145), so Arrange moves
            // it whole and never inserts into another one: its content belongs to its tag (ISO 32000-2
            // § 14.6). An unbalanced sequence runs to the end of the scan.
            sequence_end(ops, i, scan_end, &["BDC", "BMC"], "EMC")
        } else if op.is("q") {
            sequence_end(ops, i, scan_end, &["q"], "Q")
        } else if op.is("BT") {
            sequence_end(ops, i, scan_end, &[], "ET")
        } else if op.is("BI") || op.is("Do") || op.is("sh") {
            // The parser emits a whole inline image (`BI` … `ID` … `EI`) as one `BI` op, so it is a
            // unit of its own (#3146).
            i.saturating_add(1)
        } else {
            let mut j = i;
            let mut found_end = false;
            while j < scan_end {
                let Some(next) = ops.get(j) else { break };
                if matches!(next.op.as_slice(), b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" | b"n") {
                    j = j.saturating_add(1);
                    found_end = true;
                    break;
                } else if j > i
                    && matches!(
                        next.op.as_slice(),
                        b"q" | b"Q" | b"BT" | b"BI" | b"Do" | b"sh" | b"BDC" | b"BMC" | b"EMC" | b"Tj" | b"TJ" | b"'" | b"\""
                    )
                {
                    found_end = true;
                    break;
                }
                j = j.saturating_add(1);
            }
            if found_end { j } else { scan_end.max(i.saturating_add(1)) }
        };
        units.push(i..j);
        i = j;
    }
    units.retain(|u| {
        ops.get(u.clone()).is_some_and(|slice| {
            slice.iter().any(|op| {
                matches!(
                    op.op.as_slice(),
                    b"Do" | b"sh" | b"BI" | b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" | b"Tj" | b"TJ" | b"'" | b"\""
                )
            })
        })
    });
    units
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ExtractedScopeState {
    pub clip_ops: Vec<Op>,
    pub state_ops: Vec<Op>,
    pub do_op: Op,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct EffectiveGState {
    pub(crate) ca: Option<f64>,
    pub(crate) ca_stroke: Option<f64>,
    pub(crate) bm: Option<Vec<u8>>,
    pub(crate) smask: Option<MaskIdentity>,
    // Printing parameters cannot generally be reset by a content-stream operator. Retain their
    // exact values so Arrange refuses a destination whose state it cannot reconstruct.
    print_params: std::collections::BTreeMap<Vec<u8>, std::rc::Rc<Object>>,
    rendering_intent: Option<Vec<u8>>,
}

impl EffectiveGState {
    pub(crate) fn visually_differs(&self, other: &EffectiveGState) -> bool {
        (self.ca.unwrap_or(1.0) - other.ca.unwrap_or(1.0)).abs() > 1e-4
            || (self.ca_stroke.unwrap_or(1.0) - other.ca_stroke.unwrap_or(1.0)).abs() > 1e-4
            || self.bm.as_deref().unwrap_or(b"Normal") != other.bm.as_deref().unwrap_or(b"Normal")
            || self.smask != other.smask
            || self.print_params != other.print_params
    }

    #[cfg(test)]
    pub(crate) fn merge_dict(&mut self, dict: &Dict, doc: &Document, ctm: Matrix) {
        self.merge_shared(&Arc::new(Object::Dict(dict.clone())), doc, ctm);
    }

    fn merge_shared(&mut self, definition: &Arc<Object>, doc: &Document, ctm: Matrix) {
        let Some(dict) = definition.as_dict() else { return };
        for key in [b"TR".as_slice(), b"TR2", b"OP", b"op", b"OPM", b"BG", b"BG2", b"UCR", b"UCR2", b"HT"] {
            if let Some(value) = dict.get(key) {
                self.print_params.insert(key.to_vec(), std::rc::Rc::new(value.clone()));
            }
        }
        if let Some(intent) = dict.get(b"RI").map(|v| doc.resolve(v)).and_then(|v| v.as_name().map(<[u8]>::to_vec)) {
            self.rendering_intent = Some(intent);
        }
        if let Some(val) = dict.get(b"ca").map(|v| doc.resolve(v)).and_then(|v| v.as_f64()) {
            self.ca = Some(val);
        }
        if let Some(val) = dict.get(b"CA").map(|v| doc.resolve(v)).and_then(|v| v.as_f64()) {
            self.ca_stroke = Some(val);
        }
        if let Some(bm_obj) = dict.get(b"BM").map(|v| doc.resolve(v)) {
            if let Some(name) = bm_obj.as_name() {
                self.bm = Some(name.to_vec());
            } else if let Some(arr) = bm_obj.as_array()
                && let Some(first_name) = arr.first().map(|v| doc.resolve(v)).and_then(|v| v.as_name().map(|n| n.to_vec()))
            {
                self.bm = Some(first_name);
            }
        }
        if let Some(raw_smask) = dict.get(b"SMask") {
            let disabled = raw_smask.as_name() == Some(b"None") || raw_smask.as_ref().is_some_and(|r| doc.get(r).as_name() == Some(b"None"));
            self.smask = (!disabled).then(|| MaskIdentity { definition: Arc::clone(definition), ctm });
        }
    }
}

const MAX_ACTIVE_GS_OPS: usize = 128;

type ActiveGsOp = (Vec<u8>, Op, Matrix);
type ActiveGsOps = std::rc::Rc<Vec<ActiveGsOp>>;

#[derive(Clone, Default)]
struct ExtendedGStateTracker {
    stack: Vec<(EffectiveGState, ActiveGsOps)>,
    current_state: EffectiveGState,
    active_gs_ops: ActiveGsOps,
    definitions: std::collections::HashMap<Vec<u8>, Arc<Object>>,
}

impl ExtendedGStateTracker {
    fn step(&mut self, op: &Op, ext_gstates: &Dict, doc: &Document, ctm: Matrix) -> Result<(), EditError> {
        match op.op.as_slice() {
            b"ri" => self.current_state.rendering_intent = op.name(0).map(<[u8]>::to_vec),
            b"q" => {
                if self.stack.len() >= 4096 {
                    return Err(EditError::Invalid("the image graphics state is nested too deeply".into()));
                }
                self.stack.push((self.current_state.clone(), std::rc::Rc::clone(&self.active_gs_ops)));
            }
            b"Q" => {
                if let Some((prev_state, prev_ops)) = self.stack.pop() {
                    self.current_state = prev_state;
                    self.active_gs_ops = prev_ops;
                }
            }
            b"gs" => {
                let valid_gs = op.name(0).and_then(|name| {
                    let definition = self.definitions.get(name).cloned().or_else(|| {
                        let definition = doc.resolve(ext_gstates.get(name)?);
                        definition.as_dict()?;
                        self.definitions.insert(name.to_vec(), Arc::clone(&definition));
                        Some(definition)
                    })?;
                    Some((name, definition))
                });
                if let Some((name, definition)) = valid_gs {
                    self.current_state.merge_shared(&definition, doc, ctm);
                    let mut next = (*self.active_gs_ops).clone();
                    if let Some(pos) = next.iter().position(|(k, _, _)| k.as_slice() == name) {
                        next.remove(pos);
                    }
                    if next.len() < MAX_ACTIVE_GS_OPS {
                        next.push((name.to_vec(), op.clone(), ctm));
                    }
                    self.active_gs_ops = std::rc::Rc::new(next);
                }
            }
            _ => {}
        }
        Ok(())
    }
}

/// The drawing-state operators besides colour that a moved unit restores, in the order it writes them.
const DRAWING_PARAMS: [&str; 14] = ["w", "J", "j", "M", "d", "ri", "i", "Tc", "Tw", "Tz", "TL", "Tr", "Ts", "Tf"];

#[derive(Clone, Default, Debug, PartialEq)]
struct DrawingState {
    non_stroking_color: Option<SharedColorOps>,
    stroking_color: Option<SharedColorOps>,
    /// The last operator of each of [`DRAWING_PARAMS`].
    params: [Option<std::rc::Rc<Op>>; DRAWING_PARAMS.len()],
}

// Save/restore shares operand storage, including when only the current colour changes under q.
type SharedColorOps = std::rc::Rc<Vec<std::rc::Rc<Op>>>;

/// Keep the explicit or implicit colour-space selector before `sc`/`scn` (or `SC`/`SCN`).
fn set_color(slot: &mut Option<SharedColorOps>, op: &Op, space: &str) {
    match slot {
        Some(ops) if ops.first().is_some_and(|o| o.is(space) || matches!(o.op.as_slice(), b"g" | b"rg" | b"k" | b"G" | b"RG" | b"K")) => {
            let ops = std::rc::Rc::make_mut(ops);
            ops.truncate(1);
            ops.push(std::rc::Rc::new(op.clone()));
        }
        _ => *slot = Some(std::rc::Rc::new(vec![std::rc::Rc::new(op.clone())])),
    }
}

#[derive(Clone, Default, Debug)]
struct DrawingStateTracker {
    stack: Vec<DrawingState>,
    current: DrawingState,
}

impl DrawingStateTracker {
    fn step(&mut self, op: &Op) -> Result<(), EditError> {
        match op.op.as_slice() {
            b"q" => {
                if self.stack.len() >= 4096 {
                    return Err(EditError::Invalid("the image graphics state is nested too deeply".into()));
                }
                self.stack.push(self.current.clone());
            }
            b"Q" => {
                if let Some(prev) = self.stack.pop() {
                    self.current = prev;
                }
            }
            b"g" | b"rg" | b"k" | b"cs" => self.current.non_stroking_color = Some(std::rc::Rc::new(vec![std::rc::Rc::new(op.clone())])),
            b"sc" | b"scn" => set_color(&mut self.current.non_stroking_color, op, "cs"),
            b"G" | b"RG" | b"K" | b"CS" => self.current.stroking_color = Some(std::rc::Rc::new(vec![std::rc::Rc::new(op.clone())])),
            b"SC" | b"SCN" => set_color(&mut self.current.stroking_color, op, "CS"),
            _ => {
                if let Some(slot) = DRAWING_PARAMS.iter().position(|p| op.is(p)).and_then(|k| self.current.params.get_mut(k)) {
                    *slot = Some(std::rc::Rc::new(op.clone()));
                }
            }
        }
        Ok(())
    }
}

/// Initial line style, rendering intent and text-state parameters.
fn initial_param(name: &str) -> Option<Op> {
    use pdfcraft_content::num;
    let operands = match name {
        "w" => vec![num(1.0)],
        "J" | "j" => vec![num(0.0)],
        "M" => vec![num(10.0)],
        "d" => vec![Object::Array(vec![]), num(0.0)],
        "ri" => vec![Object::name("RelativeColorimetric")],
        "Tc" | "Tw" | "TL" | "Tr" | "Ts" => vec![num(0.0)],
        "Tz" => vec![num(100.0)],
        _ => return None,
    };
    Some(Op::new(name, operands))
}

/// The drawing state the image had at `source` that differs at `dest`, unless the moved unit's own
/// state operators (`extracted_state_ops`) set it.
fn compute_inherited_drawing_ops(source: &DrawingState, dest: &DrawingState, extracted_state_ops: &[Op]) -> Vec<Op> {
    let sets = |names: &[&str]| extracted_state_ops.iter().any(|o| names.iter().any(|n| o.is(n)));
    let mut ops = Vec::new();
    for (own, source, dest, black) in [
        (sets(&["g", "rg", "k", "cs"]), &source.non_stroking_color, &dest.non_stroking_color, "g"),
        (sets(&["G", "RG", "K", "CS"]), &source.stroking_color, &dest.stroking_color, "G"),
    ] {
        match (own, source, dest) {
            (true, _, _) | (false, None, None) => {}
            (false, Some(color), _) => ops.extend(color.iter().map(|op| (**op).clone())),
            (false, None, Some(_)) => ops.push(Op::new(black, vec![pdfcraft_content::num(0.0)])),
        }
    }
    let mut text_ops = Vec::new();
    for ((name, source), dest) in DRAWING_PARAMS.iter().zip(&source.params).zip(&dest.params) {
        let output = if matches!(*name, "Tc" | "Tw" | "Tz" | "TL" | "Tr" | "Ts" | "Tf") { &mut text_ops } else { &mut ops };
        match (sets(&[name]), source, dest) {
            (true, _, _) | (false, None, None) => {}
            (false, Some(op), _) => output.push((**op).clone()),
            (false, None, Some(_)) => output.extend(initial_param(name)),
        }
    }
    if !text_ops.is_empty() {
        // Forms inherit text state, even though each BT resets its text matrices.
        ops.push(Op::new("BT", vec![]));
        ops.extend(text_ops);
        ops.push(Op::new("ET", vec![]));
    }
    ops
}

/// The operators that set `clip` again, in user space. [`ImageState`] builds clips only from
/// finite points with `m`, `l`, `c` and `h`, so `None` (a quadratic segment) does not happen.
fn clip_path_to_ops(clip: &ClipPath) -> Option<Vec<Op>> {
    let mut ops = Vec::new();
    if clip.app_crop {
        ops.push(crop_marker());
    }
    for el in clip.path.elements() {
        let (name, points) = match el {
            kurbo::PathEl::MoveTo(p) => ("m", vec![*p]),
            kurbo::PathEl::LineTo(p) => ("l", vec![*p]),
            kurbo::PathEl::CurveTo(p1, p2, p3) => ("c", vec![*p1, *p2, *p3]),
            kurbo::PathEl::ClosePath => ("h", Vec::new()),
            kurbo::PathEl::QuadTo(..) => return None,
        };
        ops.push(Op::new(name, points.iter().flat_map(|p| [pdfcraft_content::num(p.x), pdfcraft_content::num(p.y)]).collect()));
    }
    if !ops.is_empty() {
        ops.push(Op::new(if clip.even_odd { "W*" } else { "W" }, vec![]));
        ops.push(Op::new("n", vec![]));
    }
    Some(ops)
}

pub(crate) fn extract_scope_state(ops: &[Op], start: usize, target: usize, initial_ctm: Matrix) -> Result<Option<ExtractedScopeState>, EditError> {
    if target >= ops.len() || start > target {
        return Ok(None);
    }
    let target_op = ops.get(target).cloned().ok_or_else(|| EditError::Invalid("the image operation is missing".into()))?;
    if start == target {
        return Ok(Some(ExtractedScopeState { clip_ops: Vec::new(), state_ops: Vec::new(), do_op: target_op }));
    }
    let mut clip_ops = Vec::new();
    let mut state_ops = Vec::new();
    let mut pending_path: Vec<Op> = Vec::new();
    let mut pending_clip = false;
    let mut active_path = false;
    let mut depth: usize = 0;
    let mut matrix = initial_ctm;
    let mut matrix_at_clip = None;

    let scan_start = if ops.get(start).is_some_and(|o| o.is("q")) { start.saturating_add(1) } else { start };

    for i in scan_start..target {
        let Some(op) = ops.get(i) else {
            return Ok(None);
        };
        match op.op.as_slice() {
            b"q" => {
                if depth >= 4096 {
                    return Err(EditError::Invalid("the image graphics state is nested too deeply".into()));
                }
                depth = depth.saturating_add(1);
            }
            b"Q" => {
                if depth == 0 {
                    return Ok(None);
                }
                depth = depth.saturating_sub(1);
            }
            _ if depth > 0 => {}
            b"cm" => {
                if active_path {
                    return Ok(None);
                }
                if let Some(m) = op.nums::<6>() {
                    matrix = Matrix(m).then(&matrix);
                }
            }
            b"m" | b"l" | b"c" | b"v" | b"y" | b"re" | b"h" => {
                active_path = true;
                pending_path.push(op.clone());
            }
            b"W" | b"W*" => {
                if !active_path {
                    return Ok(None);
                }
                pending_clip = true;
                pending_path.push(op.clone());
            }
            b"n" => {
                if pending_clip {
                    if matrix_at_clip.is_none() {
                        matrix_at_clip = Some(matrix);
                    } else if matrix_at_clip != Some(matrix) {
                        return Ok(None);
                    }
                    clip_ops.extend(std::mem::take(&mut pending_path));
                    clip_ops.push(op.clone());
                    pending_clip = false;
                    active_path = false;
                } else {
                    pending_path.clear();
                    active_path = false;
                }
            }
            b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" => {
                if pending_clip {
                    return Ok(None);
                }
                pending_path.clear();
                active_path = false;
            }
            b"gs" | b"CS" | b"cs" | b"SC" | b"sc" | b"SCN" | b"scn" | b"G" | b"g" | b"RG" | b"rg" | b"K" | b"k" | b"ri" | b"i" => {
                state_ops.push(op.clone());
            }
            b"BT" => {
                return Ok(None);
            }
            _ => {}
        }
    }

    if depth != 0 || active_path || pending_clip {
        return Ok(None);
    }

    if !clip_ops.is_empty() && matrix_at_clip != Some(Matrix::IDENTITY) {
        return Ok(None);
    }

    Ok(Some(ExtractedScopeState { clip_ops, state_ops, do_op: target_op }))
}

/// The unit `order` puts the image's unit `target_idx` next to, and whether after it. An image that
/// shares its unit with other paint at the limit moves within that unit, past or behind the paint,
/// but only when that paint is on the side the move crosses: paint after it for a forward move,
/// paint before it for a backward move. Otherwise the move would leave paint order unchanged and
/// is refused, including when that is the only unit.
fn target_destination_unit<'a>(
    units: &'a [std::ops::Range<usize>],
    target_idx: usize,
    target_unit: &'a std::ops::Range<usize>,
    order: ArrangeOrder,
    has_paint_before: bool,
    has_paint_after: bool,
) -> Result<(&'a std::ops::Range<usize>, bool), EditError> {
    let forward = matches!(order, ArrangeOrder::BringToFront | ArrangeOrder::BringForward);
    let refused = || EditError::Invalid(if forward { "the image is already in front" } else { "the image is already at the back" }.into());
    let at_limit = if forward { target_idx.saturating_add(1) >= units.len() } else { target_idx == 0 };
    if at_limit {
        let effective_in_unit = if forward { has_paint_after } else { has_paint_before };
        return if effective_in_unit { Ok((target_unit, forward)) } else { Err(refused()) };
    }
    let dest = match order {
        ArrangeOrder::BringToFront => units.last(),
        ArrangeOrder::SendToBack => units.first(),
        ArrangeOrder::BringForward => units.get(target_idx.saturating_add(1)),
        ArrangeOrder::SendBackward => target_idx.checked_sub(1).and_then(|i| units.get(i)),
    };
    dest.map(|u| (u, forward)).ok_or_else(refused)
}

/// A moved unit must not borrow a graphics or marked-content boundary from its neighbours.
fn balanced_arrange_span(ops: &[Op], range: std::ops::Range<usize>) -> bool {
    let Some(slice) = ops.get(range) else { return false };
    let (mut graphics, mut marked) = (0usize, 0usize);
    for op in slice {
        let depth = match op.op.as_slice() {
            b"q" => {
                graphics = graphics.saturating_add(1);
                continue;
            }
            b"BDC" | b"BMC" => {
                marked = marked.saturating_add(1);
                continue;
            }
            b"Q" => &mut graphics,
            b"EMC" => &mut marked,
            _ => continue,
        };
        let Some(next) = depth.checked_sub(1) else { return false };
        *depth = next;
    }
    graphics == 0 && marked == 0
}

/// What Arrange takes out: the byte span, the op where the image's own scope state starts, and the
/// ops `start..end` removed. That is the image's own `q … Q` scope inside its unit, else the `Do`
/// alone when the unit paints something else too, else the whole unit.
fn determine_arrange_spans(
    ops: &[Op],
    target: usize,
    target_unit: &std::ops::Range<usize>,
    has_other_paint: bool,
    marked_unit: bool,
) -> Result<(std::ops::Range<usize>, usize, usize, usize), EditError> {
    // Nothing is hidden for Arrange: it takes out the scope it finds, so a scope that closes past a
    // stream not read whole changes a stream past it, which `rewritten_contents` refuses.
    let scope = image_scopes(ops, target, "arranged", ops.len())
        .ok()
        .and_then(|s| s.isolated)
        .filter(|&(start, end, _)| start >= target_unit.start && end < target_unit.end);
    let unit_last = target_unit.end.saturating_sub(1);
    let (first, scope_start, last) = match scope {
        Some((start, end, _)) if has_other_paint || !marked_unit => (start, start, end),
        _ if has_other_paint => (target, target, target),
        // A marked-content unit holding only this image moves whole, with its BDC…EMC.
        // The whole sequence is removed; the image's state is rebuilt from the ops inside it.
        _ if marked_unit => (target_unit.start, target_unit.start.saturating_add(1).min(target), unit_last),
        _ => (target_unit.start, target_unit.start, unit_last),
    };
    if !balanced_arrange_span(ops, first..last.saturating_add(1)) {
        return Err(EditError::Invalid("cannot arrange an image across graphics or marked-content boundaries".into()));
    }
    let missing = || EditError::Invalid("the image content unit could not be located".into());
    let start = ops.get(first).ok_or_else(missing)?.span.start;
    let end = ops.get(last).ok_or_else(missing)?.span.end;
    Ok((start..end, scope_start, first, last.saturating_add(1)))
}

fn scan_leaking_ops(ops: &[Op], rem_start: usize, rem_end: usize) -> (Vec<Op>, bool) {
    let mut q_depth = 0usize;
    let mut leaking_ops = Vec::new();
    let mut pending_clip_path: Vec<Op> = Vec::new();
    let mut pending_clip = false;
    let mut has_leaking_clip = false;
    for op in ops.get(rem_start..rem_end).unwrap_or_default() {
        match op.op.as_slice() {
            b"q" => q_depth = q_depth.saturating_add(1),
            b"Q" => q_depth = q_depth.saturating_sub(1),
            b"m" | b"l" | b"c" | b"v" | b"y" | b"re" | b"h" if q_depth == 0 => {
                pending_clip_path.push(op.clone());
            }
            b"W" | b"W*" if q_depth == 0 => {
                if !pending_clip_path.is_empty() {
                    pending_clip = true;
                    pending_clip_path.push(op.clone());
                }
            }
            b"n" if q_depth == 0 => {
                if pending_clip {
                    pending_clip_path.push(op.clone());
                    leaking_ops.extend(std::mem::take(&mut pending_clip_path));
                    has_leaking_clip = true;
                    pending_clip = false;
                } else {
                    pending_clip_path.clear();
                }
            }
            b"rg" | b"RG" | b"g" | b"G" | b"k" | b"K" | b"cs" | b"CS" | b"sc" | b"scn" | b"SC" | b"SCN" | b"w" | b"J" | b"j" | b"M" | b"d"
            | b"ri" | b"i" | b"gs" | b"Tf" | b"Tc" | b"Tw" | b"Tz" | b"TL" | b"Tr" | b"Ts"
                if q_depth == 0 =>
            {
                leaking_ops.push(op.clone());
            }
            b"cm" if q_depth == 0 => {
                leaking_ops.push(op.clone());
            }
            _ => {
                if q_depth == 0 && !op.is("BDC") && !op.is("BMC") && !op.is("EMC") && !pending_clip {
                    pending_clip_path.clear();
                }
            }
        }
    }
    (leaking_ops, has_leaking_clip)
}

fn build_relocated_unit_ops(
    marked_open: Option<&Op>,
    source_gs_ops: &[(Op, Matrix)],
    inherited_drawing_ops: &[Op],
    extracted: ExtractedScopeState,
    dest_ctm: Matrix,
    draw_matrix: [f64; 6],
    has_closing_emc: bool,
) -> Result<Vec<Op>, EditError> {
    let mut unit_ops = Vec::new();
    if let Some(open) = marked_open {
        unit_ops.push(open.clone());
    }
    unit_ops.push(Op::new("q", vec![]));
    let mut current_ctm = dest_ctm;

    for (gs_op, target_ctm) in source_gs_ops {
        if *target_ctm != current_ctm {
            let current_inv = current_ctm.invert().ok_or_else(|| EditError::Invalid("unsupported graphics state: non-invertible CTM".into()))?;
            let delta = target_ctm.then(&current_inv);
            if !delta.0.iter().all(|v| v.is_finite()) {
                return Err(EditError::Invalid("unsupported graphics state: invalid transform coordinates".into()));
            }
            if delta != Matrix::IDENTITY {
                unit_ops.push(Op::new("cm", delta.0.map(pdfcraft_content::num).to_vec()));
                current_ctm = *target_ctm;
            }
        }
        unit_ops.push(gs_op.clone());
    }

    unit_ops.extend(inherited_drawing_ops.iter().cloned());

    let non_gs_ops = extracted.state_ops.into_iter().filter(|o| !o.is("gs"));
    unit_ops.extend(non_gs_ops);

    if !extracted.clip_ops.is_empty() {
        if current_ctm != Matrix::IDENTITY {
            let current_inv = current_ctm.invert().ok_or_else(|| EditError::Invalid("unsupported graphics state: non-invertible CTM".into()))?;
            unit_ops.push(Op::new("cm", current_inv.0.map(pdfcraft_content::num).to_vec()));
        }
        unit_ops.extend(extracted.clip_ops);
        if Matrix(draw_matrix) != Matrix::IDENTITY {
            unit_ops.push(Op::new("cm", draw_matrix.map(pdfcraft_content::num).to_vec()));
        }
    } else if Matrix(draw_matrix) != current_ctm {
        let current_inv = current_ctm.invert().ok_or_else(|| EditError::Invalid("unsupported graphics state: non-invertible CTM".into()))?;
        let delta = Matrix(draw_matrix).then(&current_inv);
        if !delta.0.iter().all(|v| v.is_finite()) {
            return Err(EditError::Invalid("unsupported graphics state: invalid transform coordinates".into()));
        }
        if delta != Matrix::IDENTITY {
            unit_ops.push(Op::new("cm", delta.0.map(pdfcraft_content::num).to_vec()));
        }
    }
    unit_ops.push(extracted.do_op);
    unit_ops.push(Op::new("Q", vec![]));
    if has_closing_emc {
        unit_ops.push(Op::new("EMC", vec![]));
    }
    Ok(unit_ops)
}

/// Paint inside `target_unit` other than the image at `target`, as `(any, before, after)`: whether
/// there is any, and whether some of it comes before the image or after it.
fn arrange_paint_flags(ops: &[Op], target: usize, target_unit: &std::ops::Range<usize>) -> (bool, bool, bool) {
    let mut has_other_paint = false;
    let mut has_paint_before = false;
    let mut has_paint_after = false;
    // A Form XObject counts as paint whatever the text rendering mode: `Tr 3` hides only the
    // text it shows, and its paths and images still paint.
    for (i, op) in ops.iter().enumerate() {
        if i < target_unit.start || i >= target_unit.end || i == target {
            continue;
        }
        let is_paint = matches!(
            op.op.as_slice(),
            b"Do" | b"Tj" | b"TJ" | b"'" | b"\"" | b"sh" | b"BI" | b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*"
        );
        if is_paint {
            has_other_paint = true;
            if i < target {
                has_paint_before = true;
            } else {
                has_paint_after = true;
            }
        }
    }
    (has_other_paint, has_paint_before, has_paint_after)
}

/// Change the stacking order of `img`, drawn on page `p` by its content streams `all`.
fn arrange_image(doc: &mut Document, p: &pdfcraft_model::Page, all: &[ContentStream], img: &PageImage, order: ArrangeOrder) -> Result<(), EditError> {
    let pieces = joined(all);
    let ops = pieces.parse().ops;
    let target = img.op;
    let target_op = ops.get(target).filter(|op| op.is("Do")).ok_or_else(|| EditError::Invalid("the image operation could not be located".into()))?;

    let is_wrapped = is_entire_page_wrapped(&ops);
    let (scan_start, scan_end) = if is_wrapped { (1, ops.len().saturating_sub(1)) } else { (0, ops.len()) };
    let units = content_units(&ops, scan_start, scan_end);
    let Some((target_idx, target_unit)) = units.iter().enumerate().find(|(_, u)| u.contains(&target)) else {
        return Err(EditError::Invalid("the image content unit could not be located".into()));
    };
    // Units are counted inside a page-wide q … Q wrapper, so separate balanced inner units are not
    // mistaken for one shared unit. A sole shared unit is handled by the directional at-limit check
    // in `target_destination_unit`: an effective move within it is allowed, an ineffective one is refused.
    let (has_other_paint, has_paint_before, has_paint_after) = arrange_paint_flags(&ops, target, target_unit);

    let (dest_unit, insert_after) = target_destination_unit(&units, target_idx, target_unit, order, has_paint_before, has_paint_after)?;
    if !balanced_arrange_span(&ops, target_unit.clone()) || !balanced_arrange_span(&ops, dest_unit.clone()) {
        return Err(EditError::Invalid("cannot arrange an image across graphics or marked-content boundaries".into()));
    }

    // A marked-content sequence that holds other content cannot be split without generating
    // a new structure element and MCID, so we refuse to rearrange it to avoid leaving the image untagged.
    // If the sequence holds only this image, the whole marked unit is moved intact.
    let marked_unit = ops.get(target_unit.start).is_some_and(|o| o.is("BDC") || o.is("BMC"));
    let marked_depth = ops.iter().take(target).fold(0usize, |depth, op| {
        if op.is("BDC") || op.is("BMC") {
            depth.saturating_add(1)
        } else if op.is("EMC") {
            depth.saturating_sub(1)
        } else {
            depth
        }
    });
    if marked_depth > usize::from(marked_unit) {
        return Err(EditError::Invalid("cannot rearrange an image out of a nested marked-content sequence".into()));
    }
    if marked_unit && has_other_paint {
        return Err(EditError::Invalid("cannot rearrange an image that shares a marked-content sequence with other content".into()));
    }

    let (mut target_span, scope_start, rem_start, rem_end) = determine_arrange_spans(&ops, target, target_unit, has_other_paint, marked_unit)?;

    let missing = || EditError::Invalid("the destination content unit could not be located".into());
    let (dest_pos, scan_target) = if insert_after {
        (dest_unit.end.checked_sub(1).and_then(|i| ops.get(i)).ok_or_else(missing)?.span.end, dest_unit.end)
    } else {
        (ops.get(dest_unit.start).ok_or_else(missing)?.span.start, dest_unit.start)
    };

    // An added item owns its entire stream: editing or deleting it replaces that stream.
    // Insert ordinary artwork next to the complete owned unit in a separate stream instead.
    let destination_piece = if insert_after {
        dest_unit.end.checked_sub(1).and_then(|i| ops.get(i)).map(|op| pieces.piece_of(op.span.end.saturating_sub(1)))
    } else {
        ops.get(dest_unit.start).map(|op| pieces.piece_of(op.span.start))
    };
    let owned_destination = destination_piece
        .filter(|piece| all.get(*piece).is_some_and(|s| doc.resolve(&s.entry).as_dict().is_some_and(|d| d.get(b"PCAdded").is_some())));
    if let Some(piece) = owned_destination {
        let whole_unit = ops.iter().enumerate().all(|(index, op)| {
            let (first, last) = pieces.pieces_of(op);
            if dest_unit.contains(&index) { first == piece && last == piece } else { piece < first || piece > last }
        });
        if !whole_unit || img.stream == piece {
            return Err(EditError::Invalid("cannot arrange an image inside an added item's content stream".into()));
        }
    }

    let (leaking_ops, has_leaking_clip) = scan_leaking_ops(&ops, rem_start, rem_end);

    let res = p.dict.get(b"Resources").map(|r| doc.resolve(r)).and_then(|r| r.as_dict().cloned()).unwrap_or_default();
    let ext_gstates = res.get(b"ExtGState").map(|g| doc.resolve(g)).and_then(|g| g.as_dict().cloned()).unwrap_or_default();

    let mut state = ImageState::new(Matrix::IDENTITY, p.crop(doc), Vec::new());
    let mut tracker = ExtendedGStateTracker::default();
    let mut drawing_tracker = DrawingStateTracker::default();
    let mut source_effective_state = EffectiveGState::default();
    let mut source_gs_ops = Vec::new();
    let mut source_drawing_state = DrawingState::default();
    let mut dest_effective_state = EffectiveGState::default();
    let mut dest_drawing_state = DrawingState::default();
    let mut dest_ctm = Matrix::IDENTITY;
    let mut scope_start_ctm = Matrix::IDENTITY;
    let mut outer_clips = Vec::new();
    let mut dest_clips = Vec::new();
    let mut ctm_before_removal = Matrix::IDENTITY;
    let mut ctm_after_removal = Matrix::IDENTITY;

    let max_scan = scan_target.max(target.saturating_add(1)).max(scope_start.saturating_add(1)).max(rem_end);
    for (i, op) in ops.iter().enumerate() {
        if i == rem_start {
            ctm_before_removal = state.placement.matrix;
        }
        if i == scope_start {
            scope_start_ctm = state.placement.matrix;
            outer_clips = state.placement.clips.clone();
        }
        if i == target {
            source_effective_state = tracker.current_state.clone();
            source_gs_ops = tracker.active_gs_ops.iter().map(|(_, op, ctm)| (op.clone(), *ctm)).collect();
            source_drawing_state = drawing_tracker.current.clone();
        }
        if i == scan_target {
            dest_effective_state = tracker.current_state.clone();
            dest_drawing_state = drawing_tracker.current.clone();
            dest_ctm = state.placement.matrix;
            dest_clips = state.placement.clips.clone();
        }
        if i >= max_scan {
            break;
        }
        state.apply(op)?;
        tracker.step(op, &ext_gstates, doc, state.placement.matrix)?;
        drawing_tracker.step(op)?;
        if op.is("gs")
            && op.name(0).and_then(|name| tracker.definitions.get(name)).and_then(|gs| gs.as_dict()).is_some_and(|gs| gs.get(b"Font").is_some())
            && let Some(font) = DRAWING_PARAMS.iter().position(|name| *name == "Tf").and_then(|index| drawing_tracker.current.params.get_mut(index))
        {
            // The replayed gs selects its font; do not overwrite it with an older direct Tf.
            *font = None;
        }
        if op.is("gs")
            && let Some(intent) = &tracker.current_state.rendering_intent
        {
            drawing_tracker.step(&Op::new("ri", vec![Object::Name(intent.clone())]))?;
        }
        if i == rem_end.saturating_sub(1) {
            ctm_after_removal = state.placement.matrix;
        }
    }
    if scan_target >= ops.len() {
        dest_effective_state = tracker.current_state.clone();
        dest_drawing_state = drawing_tracker.current.clone();
        dest_ctm = state.placement.matrix;
        dest_clips = state.placement.clips.clone();
    }
    if dest_ctm.invert().is_none() {
        return Err(EditError::Invalid("unsupported graphics state: non-invertible CTM".into()));
    }

    let owned_crop = ops.get(scope_start..target).unwrap_or_default().iter().any(|op| op.is("MP") && op.name(0) == Some(b"PdfCraftImageCrop"));
    let extracted_scope = if owned_crop { None } else { extract_scope_state(&ops, scope_start, target, scope_start_ctm)? };
    let mut extracted = match extracted_scope {
        Some(ext) => ext,
        None if scope_start != target => {
            if !marked_unit || has_other_paint {
                target_span = target_op.span.clone();
            }
            extract_scope_state(&ops, target, target, Matrix(img.draw_matrix))?
                .ok_or_else(|| EditError::Invalid("unsupported graphics state: unable to cleanly extract image scope state".into()))?
        }
        None => {
            return Err(EditError::Invalid("unsupported graphics state: unable to cleanly extract image scope state".into()));
        }
    };

    // The clips the moved unit draws itself: all of the image's when they are rebuilt from
    // `img.clips`, else those its own scope set after the clips around it.
    let all_clips = extracted.clip_ops.is_empty();
    let reemitted = if all_clips {
        img.clips.as_slice()
    } else if img.clips.starts_with(&outer_clips) {
        img.clips.get(outer_clips.len()..).unwrap_or_default()
    } else {
        return Err(EditError::Invalid("unsupported graphics state: the image clipping path cannot be cleanly preserved".into()));
    };
    // At the destination it is clipped by the clips there and the ones it draws. Moving past a
    // clip the image isn't under (or out from under one it is) would change what part shows.
    if !dest_clips.iter().all(|c| img.clips.contains(c)) || !img.clips.iter().all(|c| dest_clips.contains(c) || reemitted.contains(c)) {
        return Err(EditError::Invalid(
            "unsupported graphics state: moving the image past a clipping path would change what part of it shows".into(),
        ));
    }

    if all_clips {
        for clip in &img.clips {
            let ops = clip_path_to_ops(clip)
                .ok_or_else(|| EditError::Invalid("unsupported graphics state: the image clipping path cannot be cleanly preserved".into()))?;
            extracted.clip_ops.extend(ops);
        }
    }

    let has_inherited_clip = !img.clips.is_empty() && extracted.clip_ops.is_empty();
    if has_inherited_clip {
        return Err(EditError::Invalid("unsupported graphics state: inherited clipping path cannot be cleanly preserved".into()));
    }

    let mut reconstructed_state = dest_effective_state.clone();
    for (op, ctm) in &source_gs_ops {
        if let Some(name) = op.name(0)
            && let Some(definition) = tracker.definitions.get(name)
        {
            reconstructed_state.merge_shared(definition, doc, *ctm);
        }
    }

    if reconstructed_state.visually_differs(&source_effective_state) {
        return Err(EditError::Invalid(
            "unsupported graphics state: moving the image would alter opacity, blend mode, soft mask, or printing parameters".into(),
        ));
    }

    let marked_open = if marked_unit && !has_other_paint { ops.get(target_unit.start) } else { None };
    let has_closing_emc = marked_open.is_some() && target_unit.end.checked_sub(1).and_then(|i| ops.get(i)).is_some_and(|o| o.is("EMC"));
    let inherited_drawing_ops = compute_inherited_drawing_ops(&source_drawing_state, &dest_drawing_state, &extracted.state_ops);
    let unit_ops =
        build_relocated_unit_ops(marked_open, &source_gs_ops, &inherited_drawing_ops, extracted, dest_ctm, img.draw_matrix, has_closing_emc)?;

    let mut serialized = Vec::new();
    serialized.push(b'\n');
    serialized.extend_from_slice(&serialize_ops(&unit_ops));
    serialized.push(b'\n');

    let leaking = if let Some(inv) = ctm_before_removal.invert() { ctm_after_removal.then(&inv) } else { Matrix::IDENTITY };
    if leaking != Matrix::IDENTITY && has_leaking_clip {
        return Err(EditError::Invalid("unsupported graphics state: moving the image would alter clipping path transform".into()));
    }
    let mut leak_ops = leaking_ops;
    if leaking != Matrix::IDENTITY && leak_ops.iter().all(|o| !o.is("cm")) {
        leak_ops.insert(0, Op::new("cm", leaking.0.map(pdfcraft_content::num).to_vec()));
    }
    let removal_replacement = if !leak_ops.is_empty() {
        let mut s = Vec::new();
        s.push(b'\n');
        s.extend_from_slice(&serialize_ops(&leak_ops));
        s.push(b'\n');
        s
    } else {
        Vec::new()
    };

    if let Some(piece) = owned_destination {
        let insertion = piece.saturating_add(usize::from(insert_after));
        crate::text::drawn_before_damage(all, insertion)?;
        let changed = pieces.splice([(target_span, removal_replacement)]);
        let contents = crate::text::rewritten_contents(doc, all, changed)?;
        let mut list = match contents {
            Object::Array(list) => list,
            one => vec![one],
        };
        if insertion > list.len() {
            return Err(EditError::Invalid("the destination content stream is missing".into()));
        }
        let relocated = doc.add(Object::Stream(pdfcraft_cos::Stream::flate(Dict::new(), &serialized)));
        list.insert(insertion, Object::Ref(relocated));
        doc.update_dict(p.obj, |d| d.set(b"Contents".to_vec(), Object::Array(list)))?;
        return Ok(());
    }

    let mut edits = Vec::new();
    if dest_pos >= target_span.end {
        edits.push((target_span, removal_replacement));
        edits.push((dest_pos..dest_pos, serialized));
    } else if dest_pos <= target_span.start {
        edits.push((dest_pos..dest_pos, serialized));
        edits.push((target_span, removal_replacement));
    } else {
        return Err(EditError::Invalid("cannot arrange image into overlapping content range".into()));
    }

    let changed = pieces.splice(edits);
    let contents = crate::text::rewritten_contents(doc, all, changed)?;
    doc.update_dict(p.obj, |d| d.set(b"Contents".to_vec(), contents))?;
    Ok(())
}

/// The saved graphics-state scopes (`q … Q`) around the `Do` at `target` that paint nothing else,
/// each as `(q, Q, CTM before the q)`.
struct ImageScopes {
    /// The innermost one inside which every clip on the image is set.
    isolated: Option<(usize, usize, Matrix)>,
    /// The outermost one. It holds all of the image's private clips, but not a clip set outside it.
    outermost: Option<(usize, usize, Matrix)>,
    /// The CTM at the `Do`, and whether a clip applies there.
    placement: Matrix,
    clipped: bool,
    /// An enclosing scope holding this image was skipped because a path escaped its `Q`.
    unsafe_scope: bool,
    /// A clip was set inside the single-image scope that the path guard skipped.
    private_clip: bool,
}

impl ImageScopes {
    /// The saved graphics-state scope containing just this image and its crop, or the `Do` alone
    /// when nothing clips it. Applying a transform before that scope moves the actual clipping path
    /// as well as the pixels. A shared clip must never be moved along with unrelated artwork or text.
    ///
    /// Under a clip set outside every scope that holds only this image (a report or table drawing
    /// each picture as `q re W n cm Do Q` inside a section's clip), no scope contains every active
    /// clip. The outermost scope holding only the image is used then: it contains all of the
    /// image's private clips, which move with it, while the outer clip is shared and stays.
    fn transform_scope(&self, target: usize) -> Option<(usize, usize, Matrix)> {
        if !self.clipped {
            return Some((target, target, self.placement));
        }
        self.isolated.or(self.outermost)
    }
}

/// [`ImageScopes`] of the `Do` at `target`. An image inside a text object cannot be `done`. A scope
/// still open at op `hidden` ([`crate::text::first_op_after_damage`]) holds a stream that wasn't
/// read, which may paint there: it counts as painting something else.
fn image_scopes(ops: &[Op], target: usize, done: &str, hidden: usize) -> Result<ImageScopes, EditError> {
    image_scopes_of(ops, &std::collections::BTreeSet::from([target]), done, hidden)?
        .remove(&target)
        .ok_or_else(|| EditError::Invalid("the image operation is missing".into()))
}

/// [`image_scopes`] for every `Do` in `targets`, from one pass over the operators: a scope
/// belongs to a target when that `Do` is the only thing it paints.
fn image_scopes_of(
    ops: &[Op],
    targets: &std::collections::BTreeSet<usize>,
    done: &str,
    hidden: usize,
) -> Result<std::collections::BTreeMap<usize, ImageScopes>, EditError> {
    struct Scope {
        start: usize,
        matrix: Matrix,
        inherited_clip: bool,
        inherited_path: bool,
        /// How many things the page had painted when this scope opened.
        paint_start: usize,
        other_paint: bool,
        /// A clip was set while this scope was the innermost one.
        local_clip: bool,
    }
    let mut stack: Vec<Scope> = Vec::new();
    let mut paints = 0usize;
    let mut paint_indices: Vec<usize> = Vec::new();
    let mut matrix = Matrix::IDENTITY;
    let mut clipped = false;
    let mut path = false;
    let mut pending_clip = false;
    let mut text = false;
    let mut at_image: std::collections::BTreeMap<usize, (Matrix, bool)> = std::collections::BTreeMap::new();
    let mut isolated: std::collections::BTreeMap<usize, (usize, usize, Matrix)> = std::collections::BTreeMap::new();
    let mut outermost: std::collections::BTreeMap<usize, (usize, usize, Matrix)> = std::collections::BTreeMap::new();
    let mut unsafe_scope: std::collections::BTreeSet<usize> = std::collections::BTreeSet::new();
    let mut private_clip: std::collections::BTreeSet<usize> = std::collections::BTreeSet::new();
    for (index, op) in ops.iter().enumerate() {
        if index == hidden {
            for scope in &mut stack {
                scope.other_paint = true;
            }
        }
        match op.op.as_slice() {
            b"q" => {
                // Deep nesting elsewhere on the page must not block a bare image's move: keep
                // reading, with the operator count as the bound.
                stack.push(Scope {
                    start: index,
                    matrix,
                    inherited_clip: clipped,
                    inherited_path: path,
                    paint_start: paints,
                    other_paint: false,
                    local_clip: false,
                });
            }
            b"Q" => {
                if let Some(scope) = stack.pop() {
                    // Only an image the scope holds alone, with nothing else drawn in it.
                    let count = paints.saturating_sub(scope.paint_start);
                    if count == 1
                        && let Some(&first_paint) = paint_indices.get(scope.paint_start)
                        && targets.contains(&first_paint)
                        && !scope.other_paint
                    {
                        if scope.local_clip {
                            private_clip.insert(first_paint);
                        }
                        if !scope.inherited_path && !path {
                            let found = (scope.start, index, scope.matrix);
                            if !scope.inherited_clip {
                                isolated.entry(first_paint).or_insert(found);
                            }
                            // Scopes close inner first, so the last one recorded is the outermost.
                            outermost.insert(first_paint, found);
                        } else if path {
                            unsafe_scope.insert(first_paint);
                        }
                    }
                    matrix = scope.matrix;
                    clipped = scope.inherited_clip;
                    pending_clip = false;
                }
            }
            b"cm" => {
                if let Some(m) = op.nums::<6>() {
                    matrix = Matrix(m).then(&matrix);
                }
            }
            b"BT" => text = true,
            b"ET" => text = false,
            b"m" | b"l" | b"c" | b"v" | b"y" | b"re" | b"h" => path = true,
            b"W" | b"W*" => pending_clip = true,
            _ => {}
        }
        if targets.contains(&index) {
            if text {
                return Err(EditError::Invalid(format!("an image inside a text object cannot be {done}")));
            }
            at_image.insert(index, (matrix, clipped));
        }
        if targets.contains(&index)
            || matches!(
                op.op.as_slice(),
                b"Do" | b"Tj" | b"TJ" | b"'" | b"\"" | b"sh" | b"BI" | b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*"
            )
        {
            paint_indices.push(index);
            paints = paints.saturating_add(1);
        }
        if matches!(op.op.as_slice(), b"n" | b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*") {
            if pending_clip && let Some(scope) = stack.last_mut() {
                scope.local_clip = true;
            }
            clipped |= pending_clip;
            pending_clip = false;
            path = false;
        }
    }
    let mut out = std::collections::BTreeMap::new();
    for target in targets {
        let &(placement, clipped) = at_image.get(target).ok_or_else(|| EditError::Invalid("the image operation is missing".into()))?;
        out.insert(
            *target,
            ImageScopes {
                isolated: isolated.get(target).copied(),
                outermost: outermost.get(target).copied(),
                placement,
                clipped,
                unsafe_scope: unsafe_scope.contains(target),
                private_clip: private_clip.contains(target),
            },
        );
    }
    Ok(out)
}

/// A marked-content point identifies only the clipping path written by this editor.
/// It does not open a marked-content sequence or change the document's structure tags.
fn crop_marker() -> Op {
    Op::new("MP", vec![Object::Name(b"PdfCraftImageCrop".to_vec())])
}

/// How many graphics-state scopes (`q` without its `Q`) are open before operator `before`; the
/// output scanner's nesting budget is 4096.
fn save_depth(ops: &[Op], before: usize) -> usize {
    let mut depth = 0usize;
    for op in ops.iter().take(before) {
        if op.is("q") {
            depth = depth.saturating_add(1);
        } else if op.is("Q") {
            depth = depth.saturating_sub(1);
        }
    }
    depth
}

/// The deepest graphics-state stack reached while running `start..end`, including the depth
/// already open before `start`.
fn max_save_depth(ops: &[Op], start: usize, end: usize) -> usize {
    let mut depth = save_depth(ops, start);
    let mut max = depth;
    for op in ops.iter().take(end.min(ops.len())).skip(start) {
        if op.is("q") {
            depth = depth.saturating_add(1);
            max = max.max(depth);
        } else if op.is("Q") {
            depth = depth.saturating_sub(1);
        }
    }
    max
}

/// The editor crops in `start..target`, and whether any `PdfCraftImageCrop` marker there was not
/// recognized as a removable crop (its marker sits under an active path, or its path is not a
/// clip). Callers refuse when the second value is true, even if other crops were recognized.
fn app_crop_ranges(ops: &[Op], start: usize, target: usize) -> (Vec<std::ops::Range<usize>>, bool) {
    let mut ranges = Vec::new();
    let mut incomplete = false;
    let mut path_active = path_active_before(ops, start);
    for (index, op) in ops.iter().enumerate().take(target).skip(start) {
        if op.is("MP") && op.name(0) == Some(b"PdfCraftImageCrop") {
            let recognized = !path_active && {
                let path_start = index.saturating_add(1);
                let mut end = path_start;
                while end < target && ops.get(end).is_some_and(|o| matches!(o.op.as_slice(), b"m" | b"l" | b"c" | b"v" | b"y" | b"h" | b"re")) {
                    end = end.saturating_add(1);
                }
                end > path_start && ops.get(end).is_some_and(|o| o.is("W") || o.is("W*")) && ops.get(end.saturating_add(1)).is_some_and(|o| o.is("n"))
            };
            if recognized {
                let path_start = index.saturating_add(1);
                let mut end = path_start;
                while end < target && ops.get(end).is_some_and(|o| matches!(o.op.as_slice(), b"m" | b"l" | b"c" | b"v" | b"y" | b"h" | b"re")) {
                    end = end.saturating_add(1);
                }
                ranges.push(index..end.saturating_add(2));
            } else {
                incomplete = true;
            }
        }
        match op.op.as_slice() {
            b"m" | b"l" | b"c" | b"v" | b"y" | b"re" | b"h" => path_active = true,
            b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" | b"n" => path_active = false,
            _ => {}
        }
    }
    (ranges, incomplete)
}

/// Whether a path was being built at `upto` (before the `q` of a scope). The current path is not
/// part of the graphics state: `q`/`Q` leave it active, and only a path-ending operator clears it.
fn path_active_before(ops: &[Op], upto: usize) -> bool {
    let mut active = false;
    for op in ops.iter().take(upto) {
        match op.op.as_slice() {
            b"m" | b"l" | b"c" | b"v" | b"y" | b"re" | b"h" => active = true,
            b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" | b"n" => active = false,
            _ => {}
        }
    }
    active
}

/// The innermost `q … Q` scope around `target`, including an active trailing path that the
/// scope reader refuses for transforms.
fn enclosing_scope(ops: &[Op], target: usize) -> Option<(usize, usize)> {
    let mut stack = Vec::new();
    for (index, op) in ops.iter().enumerate().take(target) {
        if op.is("q") {
            stack.push(index);
        } else if op.is("Q") {
            stack.pop();
        }
    }
    let start = *stack.last()?;
    let mut depth = 0usize;
    for (index, op) in ops.iter().enumerate().skip(start) {
        if op.is("q") {
            depth += 1;
        } else if op.is("Q") {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return Some((start, index));
            }
        }
    }
    None
}

/// Whether `op` paints something in the page's operator stream.
fn is_paint(op: &Op) -> bool {
    matches!(op.op.as_slice(), b"Do" | b"Tj" | b"TJ" | b"'" | b"\"" | b"sh" | b"BI" | b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*")
}

/// The CTM at operator `end`, tracking `q`/`Q` and `cm` up to it.
fn ctm_at(ops: &[Op], end: usize) -> Matrix {
    let mut matrix = Matrix::IDENTITY;
    let mut stack = Vec::new();
    for op in ops.iter().take(end.min(ops.len())) {
        match op.op.as_slice() {
            b"q" => stack.push(matrix),
            b"Q" => {
                if let Some(saved) = stack.pop() {
                    matrix = saved;
                }
            }
            b"cm" => {
                if let Some(m) = op.nums::<6>() {
                    matrix = Matrix(m).then(&matrix);
                }
            }
            _ => {}
        }
    }
    matrix
}

/// The enclosing scope of a crop that is private to `target`: it holds exactly one paint (the
/// target `Do`), closes before unread content at `hidden`, and has an editor crop marker in it.
fn private_crop_scope(ops: &[Op], target: usize, hidden: usize) -> Option<usize> {
    let (start, end) = enclosing_scope(ops, target)?;
    if end >= hidden {
        return None;
    }
    if ops[start.saturating_add(1)..end].iter().filter(|op| is_paint(op)).count() != 1 {
        return None;
    }
    if path_active_before(ops, start) {
        return None;
    }
    let (ranges, incomplete) = app_crop_ranges(ops, start, target);
    if incomplete || ranges.is_empty() {
        return None;
    }
    Some(start)
}

/// Remove only crops written by PdfCraft, preserving the document author's clipping paths.
fn remove_image_crop(doc: &mut Document, p: &pdfcraft_model::Page, all: &[ContentStream], img: &PageImage) -> Result<(), EditError> {
    let pieces = joined(all);
    let ops = pieces.parse().ops;
    let target = img.op;
    let crops = |hidden| -> Result<(Vec<std::ops::Range<usize>>, bool), EditError> {
        let scope = image_scopes(&ops, target, "cropped", hidden)?;
        if let Some((start, _, _)) = scope.transform_scope(target) {
            return Ok(app_crop_ranges(&ops, start, target));
        }
        if img.has_editor_crop()
            && let Some(start) = private_crop_scope(&ops, target, hidden)
        {
            return Ok(app_crop_ranges(&ops, start, target));
        }
        Ok((Vec::new(), false))
    };
    let incomplete = "the image's PdfCraft crop has a marker that can't be safely removed, so it isn't removed";
    let (crops_there, incomplete_there) = crops(crate::text::first_op_after_damage(all, &pieces, &ops))?;
    if incomplete_there {
        return Err(EditError::Invalid(incomplete.into()));
    }
    if crops_there.is_empty() {
        // A crop in a scope that closes past a stream not read whole may clip what that stream draws.
        // Enumeration can also see a PdfCraft crop marker whose path (`W q Q n`, for example)
        // scope detection does not treat as a removable crop; say it cannot be removed rather
        // than that no crop exists.
        let (all_crops, incomplete_all) = crops(ops.len())?;
        if incomplete_all {
            return Err(EditError::Invalid(incomplete.into()));
        }
        return Err(EditError::Invalid(if !all_crops.is_empty() {
            "the image's crop may also clip what a content stream that is damaged or can't be decoded draws, so it isn't removed".into()
        } else if img.has_editor_crop() {
            "the image's PdfCraft crop cannot be safely removed from its current scope".into()
        } else {
            "the image has no PdfCraft crop to remove".into()
        }));
    }
    let crops = crops_there;
    let changed = crate::text::splice(&pieces, &ops, |index| (Vec::new(), !crops.iter().any(|r| r.contains(&index))));
    let contents = crate::text::rewritten_contents(doc, all, changed)?;
    doc.update_dict(p.obj, |d| d.set(b"Contents".to_vec(), contents))?;
    Ok(())
}

/// Change image `index` (from [`page_images`]) on `page`.
pub fn change_image(doc: &mut Document, page: usize, index: usize, change: &ImageChange) -> Result<(), EditError> {
    let images = page_images(doc, page)?;
    let img = images.get(index).cloned().ok_or_else(|| EditError::Invalid(format!("page {} has no image {}", page + 1, index + 1)))?;
    let p = page_of(doc, page)?;
    let all = content_streams(doc, &p.dict)?;
    let pieces = joined(&all);
    let ops = pieces.parse().ops;
    if !ops.get(img.op).is_some_and(|op| op.is("Do")) {
        return Err(EditError::Invalid("the image operation is missing".into()));
    }
    let old_object = img.object;
    let prune_target = matches!(change, ImageChange::Delete | ImageChange::Replace(_)).then_some(old_object).flatten();
    let mut resources = None;
    let replacement: Vec<Op> = match change {
        ImageChange::Delete => Vec::new(),
        ImageChange::Transform(t) => {
            return transform_image(doc, &p, &all, &img, *t);
        }
        ImageChange::Arrange(order) => {
            return arrange_image(doc, &p, &all, &img, *order);
        }
        ImageChange::RemoveCrop => {
            return remove_image_crop(doc, &p, &all, &img);
        }
        ImageChange::Crop(keep) => {
            return crop_image_impl(doc, &p, &all, &img, *keep);
        }
        ImageChange::Opacity(alpha) => {
            return crate::image_opacity::set_image_opacity(doc, page, &img, *alpha);
        }
        ImageChange::Ungroup => {
            if !img.is_form {
                return Err(EditError::Invalid("only grouped Form artwork can be ungrouped".into()));
            }
            let res = p.dict.get(b"Resources").map(|x| doc.resolve(x)).and_then(|x| x.as_dict().cloned()).unwrap_or_default();
            let space = crate::ungroup::page_blend_space(doc, &p.dict);
            // One allowance for the form and everything it draws.
            let mut budget = pdfcraft_cos::DecodeBudget::new(crate::ungroup::MAX_FORM_BYTES, 0);
            let crate::ungroup::Ungrouped { ops: inline, resources: mut merged, patterns, .. } =
                crate::ungroup::ungroup_ops(doc, &res, &ops, img.op, space.as_ref(), Matrix(img.matrix), &mut budget).map_err(|r| r.error)?;
            if !patterns.is_empty() {
                let mut table = merged.get(b"Pattern").map(|x| doc.resolve(x)).and_then(|x| x.as_dict().cloned()).unwrap_or_default();
                for (name, copy) in patterns {
                    table.set(name, Object::Ref(doc.add(copy)));
                }
                merged.set(b"Pattern".to_vec(), Object::Dict(table));
            }
            resources = Some(merged);
            inline
        }
        ImageChange::Replace(r) => {
            if img.is_form {
                return Err(EditError::Invalid(
                    "grouped Form artwork can be moved, resized, rotated, flipped or deleted; replacing it with a bitmap is not supported".into(),
                ));
            }
            let name = format!("PCImg{}", r.num);
            let mut res = p.dict.get(b"Resources").map(|x| doc.resolve(x)).and_then(|x| x.as_dict().cloned()).unwrap_or_default();
            let mut xo = res.get(b"XObject").map(|x| doc.resolve(x)).and_then(|x| x.as_dict().cloned()).unwrap_or_default();
            xo.set(name.clone().into_bytes(), Object::Ref(*r));
            res.set(b"XObject".to_vec(), Object::Dict(xo));
            resources = Some(res);
            vec![Op::new("Do", vec![Object::name(&name)])]
        }
    };
    let changed = crate::text::splice(&pieces, &ops, |index| if index == img.op { (replacement.clone(), false) } else { (Vec::new(), true) });
    let contents = crate::text::rewritten_contents(doc, &all, changed)?;
    doc.update_dict(p.obj, |d| {
        d.set(b"Contents".to_vec(), contents);
        if let Some(res) = resources {
            d.set(b"Resources".to_vec(), Object::Dict(res));
        }
    })?;
    if let Some(target) = prune_target {
        prune_unused_image(doc, target);
    }
    Ok(())
}

/// Inventory indexes exclude the streams that belong to added content.
pub(crate) fn selectable_images(
    doc: &Document,
    page: usize,
    excluded: &std::collections::BTreeSet<ObjRef>,
) -> Result<Vec<(usize, PageImage)>, EditError> {
    let p = page_of(doc, page)?;
    let all = content_streams(doc, &p.dict)?;
    Ok(page_images(doc, page)?
        .into_iter()
        .enumerate()
        .filter(|(_, image)| {
            image.visible_rect.is_some() && !all.get(image.stream).and_then(|s| s.entry.as_ref()).is_some_and(|r| excluded.contains(&r))
        })
        .collect())
}

/// Each added item's own `/Contents` entry occurrence, in page order, as
/// `(content stream index, added index)`.
fn added_entry_map(doc: &Document, page: usize, streams: &[ContentStream]) -> std::collections::HashMap<usize, usize> {
    let added: Vec<_> = crate::list_added(doc).into_iter().filter(|a| a.page == page).collect();
    let mut occurrences: std::collections::HashMap<ObjRef, std::collections::VecDeque<usize>> = std::collections::HashMap::new();
    for (i, stream) in streams.iter().enumerate() {
        if let Some(entry) = stream.entry.as_ref() {
            occurrences.entry(entry).or_default().push_back(i);
        }
    }
    let mut map = std::collections::HashMap::new();
    for (added_index, a) in added.iter().enumerate() {
        if let Some(entry) = occurrences.get_mut(&a.obj).and_then(std::collections::VecDeque::pop_front) {
            map.insert(entry, added_index);
        }
    }
    map
}

/// The added item whose own content stream draws page image `image_index`, when one does.
///
/// A picture placed with Add content lives in its own `/Contents` entry; the selected picture's
/// stream identifies that entry directly, even when pictures share an XObject, are cropped, or
/// their drawn matrix was rounded.
pub fn added_index_for_image(doc: &Document, page: usize, image_index: usize) -> Result<Option<usize>, EditError> {
    let p = page_of(doc, page)?;
    let streams = content_streams(doc, &p.dict)?;
    let images = page_images(doc, page)?;
    let Some(image) = images.get(image_index) else { return Ok(None) };
    Ok(added_entry_map(doc, page, &streams).get(&image.stream).copied())
}

/// Every page image drawn by an added item's own content stream, as `(image index, added index)`.
/// Repeated `/Contents` entries map each occurrence to its own added item.
pub fn added_image_indexes(doc: &Document, page: usize) -> Result<Vec<(usize, usize)>, EditError> {
    let p = page_of(doc, page)?;
    let streams = content_streams(doc, &p.dict)?;
    let images = page_images(doc, page)?;
    let map = added_entry_map(doc, page, &streams);
    Ok(images.iter().enumerate().filter_map(|(image_index, image)| map.get(&image.stream).map(|&added_index| (image_index, added_index))).collect())
}

/// Whether an XObject drawn at or after operator `from` of the page's joined operators shows
/// inside `rect` (user space).
pub(crate) fn painted_over(doc: &Document, page: usize, rect: [f64; 4], from: usize) -> Result<bool, EditError> {
    Ok(page_images(doc, page)?.iter().any(|i| i.op >= from && i.visible_rect.and_then(|v| intersection(v, rect)).is_some()))
}

fn transform_image(
    doc: &mut Document,
    page: &pdfcraft_model::Page,
    streams: &[ContentStream],
    image: &PageImage,
    transform: [f64; 6],
) -> Result<(), EditError> {
    if !transform.iter().all(|v| v.is_finite() && v.abs() <= 1e12) {
        return Err(EditError::Invalid("the image transform must be finite and no larger than 1e12".into()));
    }
    let pieces = joined(streams);
    let ops = pieces.parse().ops;
    let target = image.op;
    if !ops.get(target).is_some_and(|op| op.is("Do")) {
        return Err(EditError::Invalid("the image operation could not be located".into()));
    }
    // A private path crop moves with its image regardless of intervening state operators.
    // Shared crops retain the existing fixed-clip behavior, preserving neighbouring paint.
    let hidden = crate::text::first_op_after_damage(streams, &pieces, &ops);
    let scopes = image_scopes(&ops, target, "transformed", hidden)?;
    let (start, end, placement) = match scopes.transform_scope(target) {
        Some(scope) => scope,
        None if image.has_editor_crop() => return Err(EditError::Invalid("the image crop cannot be moved independently".into())),
        None if scopes.unsafe_scope && scopes.clipped => {
            return Err(EditError::Invalid("the image's clip shares a path that escapes its scope; it can't be moved alone".into()));
        }
        None if scopes.private_clip => {
            return Err(EditError::Invalid("the image's clip is set inside its own scope; it can't be moved alone".into()));
        }
        None => (target, target, Matrix(image.draw_matrix)),
    };
    let inverse = placement.invert().ok_or_else(|| EditError::Invalid("the image has no area".into()))?;
    let local = placement.then(&Matrix(transform)).then(&inverse);
    if !local.0.iter().all(|v| v.is_finite() && v.abs() <= 1e12) {
        return Err(EditError::Invalid("the image transform is too large".into()));
    }
    let placement_ok = |old: Matrix, new: Matrix| -> bool {
        let expected = old.then(&Matrix(transform));
        let linear_scale = old.0[..4].iter().chain(&expected.0[..4]).fold(1.0_f64, |m, v| m.max(v.abs()));
        let linear_tolerance = 1e-7 * linear_scale;
        let displacement = transform[4].abs().max(transform[5].abs());
        let translation_tolerance = 1e-7 * displacement.max(1.0);
        let linear_ok = new.0[..4].iter().zip(&expected.0[..4]).all(|(a, b)| a.is_finite() && b.is_finite() && (a - b).abs() <= linear_tolerance);
        let translation_ok =
            new.0[4..].iter().zip(&expected.0[4..]).all(|(a, b)| a.is_finite() && b.is_finite() && (a - b).abs() <= translation_tolerance);
        linear_ok && translation_ok
    };
    let verify_direct = || -> Result<(), EditError> {
        let before = ctm_at(&ops, start);
        let old = replay_image_ctm(&ops, start, target, before, None, None)
            .ok_or_else(|| EditError::Invalid("the image transform cannot be read".into()))?;
        let new = replay_image_ctm(&ops, start, target, local.then(&before), None, None)
            .ok_or_else(|| EditError::Invalid("the image transform cannot be placed accurately".into()))?;
        if !placement_ok(old, new) {
            return Err(EditError::Invalid("the image transform cannot be placed accurately".into()));
        }
        Ok(())
    };

    // Already alone in a `q cm … Q` (its own placement, or the wrapper an earlier edit added):
    // change that `cm` in place. The CTM inside is `local · cm · outer` either way.
    if let Some((at, cm)) = enclosing_transform(&ops, start, end, hidden) {
        let folded = local.then(&cm);
        if !folded.0.iter().all(|v| v.is_finite() && v.abs() <= 1e12) {
            return Err(EditError::Invalid("the image transform is too large".into()));
        }
        let before = ctm_at(&ops, at);
        let old =
            replay_image_ctm(&ops, at, target, before, None, None).ok_or_else(|| EditError::Invalid("the image transform cannot be read".into()))?;
        let new = replay_image_ctm(&ops, at, target, before, Some((at, folded)), None)
            .ok_or_else(|| EditError::Invalid("the image transform cannot be placed accurately".into()))?;
        if !placement_ok(old, new) {
            return Err(EditError::Invalid("the image transform cannot be placed accurately".into()));
        }
        let changed = crate::text::splice(&pieces, &ops, |index| {
            if index == at { (vec![Op::new("cm", folded.0.map(Object::Real).to_vec())], false) } else { (Vec::new(), true) }
        });
        let contents = crate::text::rewritten_contents(doc, streams, changed)?;
        doc.update_dict(page.obj, |d| d.set(b"Contents".to_vec(), contents))?;
        return Ok(());
    }
    let scope_at = if start == end { target } else { start };
    if save_depth(&ops, scope_at) >= 4096 || (start != end && max_save_depth(&ops, start, end) >= 4096) {
        return Err(EditError::Invalid("the image is nested too deeply to add another isolation scope".into()));
    }
    verify_direct()?;
    let changed = crate::text::splice(&pieces, &ops, |index| {
        if index == start {
            let mut out = vec![Op::new("q", vec![]), Op::new("cm", local.0.map(Object::Real).to_vec())];
            if start == end {
                out.extend(ops.get(index).cloned());
                out.push(Op::new("Q", vec![]));
                return (out, false);
            }
            (out, true)
        } else if index == end {
            let mut out: Vec<_> = ops.get(index).cloned().into_iter().collect();
            out.push(Op::new("Q", vec![]));
            (out, false)
        } else {
            (Vec::new(), true)
        }
    });
    let contents = crate::text::rewritten_contents(doc, streams, changed)?;
    doc.update_dict(page.obj, |d| d.set(b"Contents".to_vec(), contents))?;
    Ok(())
}

/// Crop: clip the image's drawing to `keep` (user space). The clip goes just inside the scope
/// that holds the image and its private crop (or a new `q … Q` around the `Do`), written in
/// that scope's coordinates as the box's four corners, so a turned image crops to an upright
/// box too and a later transform of the scope moves the crop with the pixels.
fn crop_image_impl(
    doc: &mut Document,
    page: &pdfcraft_model::Page,
    streams: &[ContentStream],
    image: &PageImage,
    keep: [f64; 4],
) -> Result<(), EditError> {
    if image.is_form {
        return Err(EditError::Invalid("cropping grouped Form artwork is not supported".into()));
    }
    if !keep.iter().all(|v| v.is_finite() && v.abs() <= 1e12) {
        return Err(EditError::Invalid("the crop box must be finite and no larger than 1e12".into()));
    }
    let [x0, y0, x1, y1] = [keep[0].min(keep[2]), keep[1].min(keep[3]), keep[0].max(keep[2]), keep[1].max(keep[3])];
    if x1 - x0 < 1e-6 || y1 - y0 < 1e-6 {
        return Err(EditError::Invalid("the crop box has no area".into()));
    }
    if intersection(image.rect, [x0, y0, x1, y1]).is_none() {
        return Err(EditError::Invalid("the crop box does not intersect the image".into()));
    }

    let pieces = joined(streams);
    let ops = pieces.parse().ops;
    let target = image.op;
    if !ops.get(target).is_some_and(|op| op.is("Do")) {
        return Err(EditError::Invalid("the image operation could not be located".into()));
    }
    let hidden = crate::text::first_op_after_damage(streams, &pieces, &ops);
    let scopes = image_scopes(&ops, target, "cropped", hidden)?;
    let (start, end, placement) = match scopes.transform_scope(target) {
        Some(scope) => scope,
        None if image.has_editor_crop() => {
            let start = private_crop_scope(&ops, target, hidden)
                .ok_or_else(|| EditError::Invalid("the image's PdfCraft crop cannot be safely replaced".into()))?;
            let end = enclosing_scope(&ops, target).map(|(_, end)| end).unwrap_or(start);
            (start, end, ctm_at(&ops, start))
        }
        None => (target, target, Matrix(image.draw_matrix)),
    };
    if start == end && save_depth(&ops, target) >= 4096 {
        return Err(EditError::Invalid("the image is nested too deeply to add a crop scope".into()));
    }
    let crop_at = if start == end { target } else { start.saturating_add(1) };
    if path_active_before(&ops, crop_at) {
        return Err(EditError::Invalid("the image's crop cannot be added while a path is unfinished".into()));
    }
    let inverse = placement.invert().ok_or_else(|| EditError::Invalid("the image has no area".into()))?;
    let corners = [(x0, y0), (x1, y0), (x1, y1), (x0, y1)].map(|(x, y)| inverse.apply(x, y));
    if !corners.iter().all(|(x, y)| x.is_finite() && y.is_finite() && x.abs() <= 1e12 && y.abs() <= 1e12) {
        return Err(EditError::Invalid("the crop box is too large for the image's placement".into()));
    }
    let is_axis_aligned = ((corners[0].1 - corners[1].1).abs() < 1e-4
        && (corners[1].0 - corners[2].0).abs() < 1e-4
        && (corners[2].1 - corners[3].1).abs() < 1e-4
        && (corners[3].0 - corners[0].0).abs() < 1e-4)
        || ((corners[0].0 - corners[1].0).abs() < 1e-4
            && (corners[1].1 - corners[2].1).abs() < 1e-4
            && (corners[2].0 - corners[3].0).abs() < 1e-4
            && (corners[3].1 - corners[0].1).abs() < 1e-4);
    let mut clip: Vec<Op> = if is_axis_aligned {
        let min_x = corners.iter().map(|(x, _)| *x).fold(f64::INFINITY, f64::min);
        let max_x = corners.iter().map(|(x, _)| *x).fold(f64::NEG_INFINITY, f64::max);
        let min_y = corners.iter().map(|(_, y)| *y).fold(f64::INFINITY, f64::min);
        let max_y = corners.iter().map(|(_, y)| *y).fold(f64::NEG_INFINITY, f64::max);
        vec![
            Op::new("re", vec![Object::Real(min_x), Object::Real(min_y), Object::Real(max_x - min_x), Object::Real(max_y - min_y)]),
            Op::new("W", vec![]),
            Op::new("n", vec![]),
        ]
    } else {
        corners
            .iter()
            .enumerate()
            .map(|(i, (x, y))| Op::new(if i == 0 { "m" } else { "l" }, vec![Object::Real(*x), Object::Real(*y)]))
            .chain([Op::new("h", vec![]), Op::new("W", vec![]), Op::new("n", vec![])])
            .collect()
    };
    clip.insert(0, crop_marker());
    // Replace only our identified crop; an author's path must remain intact.
    let (old_crops, incomplete) = app_crop_ranges(&ops, start, target);
    if incomplete {
        return Err(EditError::Invalid("the image's PdfCraft crop has a marker that can't be safely replaced, so it isn't replaced".into()));
    }
    let insert_at = start.saturating_add(1);
    let changed = crate::text::splice(&pieces, &ops, |index| {
        if start == end && index == target {
            // No scope of its own yet: one around the drawing, with the crop inside.
            let mut out = vec![Op::new("q", vec![])];
            out.extend(clip.iter().cloned());
            out.extend(ops.get(index).cloned());
            out.push(Op::new("Q", vec![]));
            (out, false)
        } else if start != end && index == insert_at {
            // Inside the scope's `q`, before whatever it draws (in place of its old crop).
            (clip.clone(), !old_crops.iter().any(|r| r.contains(&index)))
        } else if old_crops.iter().any(|r| r.contains(&index)) {
            (Vec::new(), false)
        } else {
            (Vec::new(), true)
        }
    });
    let contents = crate::text::rewritten_contents(doc, streams, changed)?;
    doc.update_dict(page.obj, |d| d.set(b"Contents".to_vec(), contents))?;
    Ok(())
}

/// The `Do` of each image `indexes` (from [`page_images`]) on `page`, as an index among the
/// page's joined operators: what Copy takes of them.
pub(crate) fn image_ops(doc: &Document, page: usize, indexes: &[usize]) -> Result<Vec<usize>, EditError> {
    if indexes.is_empty() {
        return Ok(Vec::new());
    }
    let images = page_images(doc, page)?;
    indexes
        .iter()
        .map(|i| {
            images
                .get(*i)
                .map(|image| image.op)
                .ok_or_else(|| EditError::Invalid("a selected image no longer exists; select the objects again".into()))
        })
        .collect()
}

/// Replay the graphics-state transforms from `from` through `to`, optionally replacing and/or
/// inserting one `cm`, starting with `base` as the CTM.
fn replay_image_ctm(
    ops: &[Op],
    from: usize,
    to: usize,
    base: Matrix,
    replace: Option<(usize, Matrix)>,
    insert: Option<(usize, Matrix)>,
) -> Option<Matrix> {
    let mut ctm = base;
    let mut stack = Vec::new();
    for i in from..=to {
        if let Some((at, matrix)) = insert
            && at == i
        {
            ctm = matrix.then(&ctm);
        }
        if let Some((at, matrix)) = replace
            && at == i
        {
            if !ops.get(i)?.is("cm") {
                return None;
            }
            ctm = matrix.then(&ctm);
            continue;
        }
        let op = ops.get(i)?;
        match op.op.as_slice() {
            b"q" => stack.push(ctm),
            b"Q" => ctm = stack.pop()?,
            b"cm" => {
                let matrix = Matrix(op.nums::<6>()?);
                matrix.0.iter().all(|v| v.is_finite()).then_some(())?;
                ctm = matrix.then(&ctm);
            }
            _ => {}
        }
    }
    Some(ctm)
}

/// Whether the final image CTM changed by exactly the requested user-space translation.
fn image_move_preserved(old: Matrix, new: Matrix, offset: [f64; 2]) -> bool {
    let expected = old.then(&Matrix([1.0, 0.0, 0.0, 1.0, offset[0], offset[1]]));
    let scale = offset[0].abs().max(offset[1].abs()).max(1.0);
    let tolerance = 1e-7 * scale;
    new.0.iter().zip(&expected.0).all(|(a, b)| a.is_finite() && b.is_finite() && (a - b).abs() <= tolerance)
}

/// Whether folding `fold` (the `cm` index and the matrix replacing it) in place of `old_cm` keeps the final image placement moved by `offset`.
fn folded_move_preserved(ops: &[Op], from: usize, target: usize, scope: Matrix, fold: (usize, Matrix), enclosing: bool, offset: [f64; 2]) -> bool {
    let (at, folded) = fold;
    let (from, base) = if enclosing { (at, ctm_at(ops, at)) } else { (from, scope) };
    let Some(old) = replay_image_ctm(ops, from, target, base, None, None) else { return false };
    let Some(new) = replay_image_ctm(ops, from, target, base, Some((at, folded)), None) else { return false };
    image_move_preserved(old, new, offset)
}

/// Insert the translation after the leading transforms and before any clip, refusing if that
/// placement does not preserve the requested move.
fn insert_move_fallback(
    ops: &[Op],
    start: usize,
    target: usize,
    scope: Matrix,
    offset: [f64; 2],
    inserts: &mut std::collections::BTreeMap<usize, Matrix>,
    wrapped: &mut std::collections::BTreeSet<usize>,
) -> Result<(), EditError> {
    let mut at = if start == target { target } else { start + 1 };
    if start != target {
        while at < target && ops.get(at).is_some_and(|op| op.is("cm")) {
            at += 1;
        }
    }
    // The translation is inserted at `at`; its local basis is the CTM there, not the scope entry.
    let Some(ctm) = (if at > start { replay_image_ctm(ops, start, at - 1, scope, None, None) } else { Some(scope) }) else {
        return Err(EditError::Invalid("the image transform cannot be read".into()));
    };
    let Some(inverse) = ctm.invert() else {
        return Err(EditError::Invalid("the image move cannot be placed accurately".into()));
    };
    let [a, b, c, d, _, _] = inverse.0;
    let local = Matrix([1.0, 0.0, 0.0, 1.0, a * offset[0] + c * offset[1], b * offset[0] + d * offset[1]]);
    if !local.0.iter().all(|v| v.is_finite() && v.abs() <= 1e12) {
        return Err(EditError::Invalid("the image move is too large".into()));
    }
    let Some(old) = replay_image_ctm(ops, start, target, scope, None, None) else {
        return Err(EditError::Invalid("the image transform cannot be read".into()));
    };
    let Some(new) = replay_image_ctm(ops, start, target, scope, None, Some((at, local))) else {
        return Err(EditError::Invalid("the image move cannot be placed accurately".into()));
    };
    if !image_move_preserved(old, new, offset) {
        return Err(EditError::Invalid("the image move cannot be placed accurately".into()));
    }
    if start == target {
        wrapped.insert(at);
    }
    inserts.entry(at).or_insert(local);
    Ok(())
}

/// Plan all transforms before changing a stream; indexes refer to the original inventory.
/// Splice only the chosen Do operators and preserve all other bytes and stream dictionaries.
pub(crate) fn translate_images(doc: &mut Document, page: usize, indexes: &[usize], offset: [f64; 2]) -> Result<(), EditError> {
    if indexes.is_empty() {
        return Ok(());
    }
    let images = page_images(doc, page)?;
    let p = page_of(doc, page)?;
    let all = content_streams(doc, &p.dict)?;
    let mut plans = std::collections::BTreeMap::new();
    for index in indexes {
        let image = images.get(*index).ok_or_else(|| EditError::Invalid("a selected image no longer exists".into()))?;
        let placement = Matrix(image.draw_matrix);
        let inverse = placement.invert().ok_or_else(|| EditError::Invalid("a selected image has no area".into()))?;
        let [a, b, c, d, _, _] = inverse.0;
        let movement = Matrix([1.0, 0.0, 0.0, 1.0, a * offset[0] + c * offset[1], b * offset[0] + d * offset[1]]);
        if !movement.0.iter().all(|v| v.is_finite() && v.abs() <= 1e12) {
            return Err(EditError::Invalid("the image move is too large".into()));
        }
        plans.insert(image.op, (movement, placement, offset));
    }
    let pieces = joined(&all);
    let ops = pieces.parse().ops;
    let hidden = crate::text::first_op_after_damage(&all, &pieces, &ops);
    let mut inside_text = false;
    for (index, op) in ops.iter().enumerate() {
        if op.is("BT") {
            inside_text = true;
        } else if op.is("ET") {
            inside_text = false;
        } else if inside_text && plans.contains_key(&index) {
            return Err(EditError::Invalid("an image inside a text object cannot be moved in a group".into()));
        }
    }
    // The scopes around every moved image, from one pass: both loops below look at them.
    let scopes_of = image_scopes_of(&ops, &plans.keys().copied().collect(), "moved", hidden)?;
    let mut folds = std::collections::BTreeMap::new();
    // An image with no `q … Q` of its own gets one, so the `cm` cannot outlive its `Do`.
    let mut inserts = std::collections::BTreeMap::new();
    let mut wrapped = std::collections::BTreeSet::new();
    for image in images.iter().filter(|image| image.has_editor_crop()) {
        let Some(&(_, _, offset)) = plans.get(&image.op) else { continue };
        let Some((start, end, placement)) = scopes_of.get(&image.op).and_then(|scopes| scopes.transform_scope(image.op)) else {
            return Err(EditError::Invalid("the image crop cannot be moved independently".into()));
        };
        let inverse = placement.invert().ok_or_else(|| EditError::Invalid("a selected image has no area".into()))?;
        let [a, b, c, d, _, _] = inverse.0;
        let local = Matrix([1.0, 0.0, 0.0, 1.0, a * offset[0] + c * offset[1], b * offset[0] + d * offset[1]]);
        if !local.0.iter().all(|v| v.is_finite() && v.abs() <= 1e12) {
            return Err(EditError::Invalid("the image move is too large".into()));
        }
        let leading_transform = || {
            let at = start.checked_add(1)?;
            if start >= end || !ops.get(start)?.is("q") || !ops.get(at)?.is("cm") {
                return None;
            }
            ops.get(at)?.nums::<6>().map(|m| (at, Matrix(m)))
        };
        // An enclosing cm is before the captured placement; an inside-scope cm is after it.
        // Their multiplication orders differ when that cm scales or shears a translation.
        let enclosing = enclosing_transform(&ops, start, end, hidden).map(|(at, cm)| (at, cm, local.then(&cm), true));
        let leading = leading_transform().map(|(at, cm)| (at, cm, cm.then(&local), false));
        let folded = enclosing.or(leading);
        if let Some((at, _cm, folded, enclosing)) = folded {
            if !folded.0.iter().all(|v| v.is_finite() && v.abs() <= 1e12) {
                return Err(EditError::Invalid("the image move is too large".into()));
            }
            if folded_move_preserved(&ops, start, image.op, placement, (at, folded), enclosing, offset) {
                folds.insert(at, folded);
            } else {
                insert_move_fallback(&ops, start, image.op, placement, offset, &mut inserts, &mut wrapped)?;
            }
        } else {
            insert_move_fallback(&ops, start, image.op, placement, offset, &mut inserts, &mut wrapped)?;
        }
        plans.remove(&image.op);
    }
    if plans.keys().any(|index| !ops.get(*index).is_some_and(|op| op.is("Do"))) {
        return Err(EditError::Invalid("a selected image operation is missing".into()));
    }
    // Move each image together with the clip that belongs to it, by applying the user-space
    // translation just inside its own graphics-state scope, exactly as a single-image move does.
    // Folding into the `cm` an earlier move left there keeps repeated moves from adding an
    // operator each time.
    for (target, (_, placement, _)) in &plans {
        let has_editor_crop = images.iter().any(|image| image.op == *target && image.has_editor_crop());
        let (start, end, scope) = match scopes_of.get(target).and_then(|scopes| scopes.transform_scope(*target)) {
            Some(scope) => scope,
            None if has_editor_crop => return Err(EditError::Invalid("the image crop cannot be moved independently".into())),
            None if scopes_of.get(target).is_some_and(|scopes| scopes.unsafe_scope && scopes.clipped) => {
                return Err(EditError::Invalid("an image's clip shares a path that escapes its scope; it can't be moved alone".into()));
            }
            None if scopes_of.get(target).is_some_and(|scopes| scopes.private_clip) => {
                return Err(EditError::Invalid("an image's clip is set inside its own scope; it can't be moved alone".into()));
            }
            None => (*target, *target, *placement),
        };
        let inverse = scope.invert().ok_or_else(|| EditError::Invalid("a selected image has no area".into()))?;
        let [a, b, c, d, _, _] = inverse.0;
        let local = Matrix([1.0, 0.0, 0.0, 1.0, a * offset[0] + c * offset[1], b * offset[0] + d * offset[1]]);
        if let Some((at, cm)) = enclosing_transform(&ops, start, end, hidden) {
            let folded = local.then(&cm);
            if folded.0.iter().all(|v| v.is_finite() && v.abs() <= 1e12) {
                if folded_move_preserved(&ops, start, *target, scope, (at, folded), true, offset) {
                    folds.insert(at, folded);
                    continue;
                }
                insert_move_fallback(&ops, start, *target, scope, offset, &mut inserts, &mut wrapped)?;
                continue;
            }
        }
        // Just inside the scope: before its clip, or before the `Do` when it has none.
        let at = if start == end { start } else { start + 1 };
        let existing = ops.get(at).filter(|op| op.is("cm")).and_then(|op| op.nums::<6>()).map(Matrix);
        if let Some(cm) = existing {
            // An in-scope `cm` is applied before the local translation (as the editor-crop
            // path folds it); `local.then(&cm)` would scale the translation too.
            let folded = cm.then(&local);
            if folded.0.iter().all(|v| v.is_finite() && v.abs() <= 1e12) {
                if folded_move_preserved(&ops, start, *target, scope, (at, folded), false, offset) {
                    folds.insert(at, folded);
                    continue;
                }
                insert_move_fallback(&ops, start, *target, scope, offset, &mut inserts, &mut wrapped)?;
                continue;
            }
        }
        insert_move_fallback(&ops, start, *target, scope, offset, &mut inserts, &mut wrapped)?;
    }
    let data = crate::text::splice(&pieces, &ops, |index| {
        if let Some(m) = folds.remove(&index) {
            return (vec![Op::new("cm", m.0.map(Object::Real).to_vec())], false);
        }
        if let Some(local) = inserts.remove(&index) {
            if wrapped.remove(&index) {
                let mut out = vec![Op::new("q", vec![]), Op::new("cm", local.0.map(Object::Real).to_vec())];
                out.extend(ops.get(index).cloned());
                out.push(Op::new("Q", vec![]));
                return (out, false);
            }
            return (vec![Op::new("cm", local.0.map(Object::Real).to_vec())], true);
        }
        (Vec::new(), true)
    });
    let contents = crate::text::rewritten_contents(doc, &all, data)?;
    doc.update_dict(p.obj, |d| d.set(b"Contents".to_vec(), contents))?;
    Ok(())
}

#[cfg(test)]
mod allocation_tests {
    use super::*;

    #[test]
    fn saved_drawing_states_share_large_operand_storage() {
        let mut tracker = DrawingStateTracker::default();
        let parsed = parse(b"[1 2 3 4 5 6 7 8] 0 d /Pattern cs 1 2 3 4 5 6 /P scn q q q");
        for op in &parsed.ops {
            tracker.step(op).unwrap();
        }
        for state in &tracker.stack {
            let dash = state.params[4].as_ref().unwrap();
            let current_dash = tracker.current.params[4].as_ref().unwrap();
            assert!(std::ptr::eq(dash.operands.as_ptr(), current_dash.operands.as_ptr()), "q must share the dash operands instead of cloning them");
            let color = state.non_stroking_color.as_ref().unwrap().last().unwrap();
            let current_color = tracker.current.non_stroking_color.as_ref().unwrap().last().unwrap();
            assert!(std::ptr::eq(color.operands.as_ptr(), current_color.operands.as_ptr()), "q must share scn operands instead of cloning them");
        }
        let saved = tracker.current.clone();
        for op in &parse(b"[9 10] 0 d 4 5 6 /Other scn Q").ops {
            tracker.step(op).unwrap();
        }
        assert_eq!(tracker.current, saved, "changing shared operands must preserve the saved state");
    }

    #[test]
    fn review_soft_mask_identity_includes_establishment_matrix() {
        let doc = Document::new_empty();
        let mask = Dict::from_iter([(b"S".to_vec(), Object::name("Alpha")), (b"G".to_vec(), Object::Ref(ObjRef::new(8, 0)))]);
        let definition = Dict::from_iter([(b"SMask".to_vec(), Object::Dict(mask))]);
        let states = Dict::from_iter([(b"A".to_vec(), Object::Dict(definition))]);
        let mut tracker = ExtendedGStateTracker::default();
        let op = Op::new("gs", vec![Object::name("A")]);
        tracker.step(&op, &states, &doc, Matrix::IDENTITY).unwrap();
        let before = tracker.current_state.clone();
        tracker.step(&op, &states, &doc, Matrix::translate(50.0, 0.0)).unwrap();
        assert!(before.visually_differs(&tracker.current_state), "the same mask established under a different CTM is a different effective mask");
    }

    #[test]
    fn arrange_paint_flags_counts_a_form_drawn_in_invisible_text_mode() {
        // `Tr 3` hides text, not the paths and images a Form draws.
        let ops =
            vec![Op::new("Do", vec![Object::name("Target")]), Op::new("Tr", vec![Object::Real(3.0)]), Op::new("Do", vec![Object::name("Form")])];
        assert_eq!(arrange_paint_flags(&ops, 0, &(0..ops.len())), (true, false, true));
    }
}
