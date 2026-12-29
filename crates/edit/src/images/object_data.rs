//! Read-only inspection of user properties on marked page artwork (ISO 32000-1 §14.7.5.4).
use super::{ClipPath, ImageState, intersection, page_of};
use crate::EditError;
use crate::text::{content_streams_within, joined};
use kurbo::{Affine, BezPath, ParamCurve, ParamCurveArclen, ParamCurveNearest, PathEl, Point, Shape};
use pdfcraft_content::Matrix;
use pdfcraft_cos::{Dict, Document, ObjRef, Object};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

#[derive(Clone, Debug)]
pub struct ObjectData {
    pub title: String,
    pub properties: Vec<(String, String)>,
    pub bounds: [f64; 4],
}

#[derive(Clone, Debug, Default)]
pub struct PageObjectData {
    pub objects: Vec<ObjectData>,
    paints: Vec<Paint>,
}

#[derive(Clone, Debug)]
struct Paint {
    owner: usize,
    bounds: [f64; 4],
    path: BezPath,
    fill: Option<bool>,
    stroke: Option<(Pen, Affine)>,
    clips: Vec<ClipPath>,
}

#[derive(Clone, Debug)]
struct Pen {
    width: f64,
    dash: Arc<[f64]>,
    phase: f64,
}

impl Pen {
    fn set_dash(&mut self, pattern: Option<(Vec<f64>, f64)>) {
        if let Some((mut dash, phase)) = pattern
            && dash.iter().all(|v| *v >= 0.)
        {
            if dash.len() % 2 != 0 {
                dash.extend_from_within(..);
            }
            self.dash = dash.into();
            self.phase = phase;
        }
    }

    /// Check the nearest point in stroke space. Measure distance along the
    /// subpath without expanding a short repeating dash into unbounded geometry.
    fn hit(&self, path: &BezPath, point: Point, inverse: Affine) -> bool {
        let p = inverse * point;
        let cycle: f64 = self.dash.iter().sum();
        let mut rest = path.elements();
        while !rest.is_empty() {
            let end = rest.iter().skip(1).position(|e| matches!(e, PathEl::MoveTo(_))).map_or(rest.len(), |i| i + 1);
            let (subpath, next) = rest.split_at(end);
            rest = next;
            let mut distance = self.phase;
            for segment in kurbo::segments(subpath.iter().copied()) {
                let segment = inverse * segment;
                let near = segment.nearest(p, 0.1);
                if near.distance_sq <= self.width * self.width * 0.25 {
                    if cycle == 0. {
                        return true;
                    }
                    let mut at = (distance + segment.subsegment(0.0..near.t).arclen(0.1)).rem_euclid(cycle);
                    for (i, length) in self.dash.iter().enumerate() {
                        if at < *length {
                            if i % 2 == 0 {
                                return true;
                            }
                            break;
                        }
                        at -= length;
                    }
                }
                if cycle > 0. {
                    distance += segment.arclen(0.1);
                }
            }
        }
        false
    }
}

impl PageObjectData {
    /// Topmost tagged paint at a point in the page's default user space.
    pub fn hit(&self, point: [f64; 2]) -> Option<usize> {
        let p = Point::new(point[0], point[1]);
        self.paints
            .iter()
            .rev()
            .find(|paint| {
                let [l, b, r, t] = paint.bounds;
                if p.x < l || p.x > r || p.y < b || p.y > t {
                    return false;
                }
                let fill = |path: &BezPath, even: bool| {
                    let w = path.winding(p);
                    if even { w % 2 != 0 } else { w != 0 }
                };
                paint.clips.iter().all(|c| fill(&c.path, c.even_odd))
                    && (paint.fill.is_some_and(|even| fill(&paint.path, even))
                        || paint.stroke.as_ref().is_some_and(|(pen, inverse)| pen.hit(&paint.path, p, *inverse)))
            })
            .map(|p| p.owner)
    }
}

/// A catalog advertises user properties only with the flag and a structure tree.
pub fn has_object_data(doc: &Document) -> bool {
    let Some(catalog) = doc.root().map(|r| doc.get(r)) else { return false };
    let Some(cat) = catalog.as_dict() else { return false };
    let mut held_info = None;
    let Some(info) = crate::text::resource_dict(doc, cat, b"MarkInfo", &mut held_info) else { return false };
    info.get(b"UserProperties").is_some_and(|o| matches!(&*doc.resolve(o), Object::Bool(true)))
        && crate::text::resource_dict(doc, cat, b"StructTreeRoot", &mut None).is_some()
}

fn limit() -> EditError {
    EditError::Invalid("the page exceeds the object data inspection limit".into())
}

/// Read the entry for this page, whether the number tree is flat or uses intermediate /Kids.
fn parent_array(doc: &Document, root: &Object, key: i64) -> Result<Option<Arc<Object>>, EditError> {
    let mut stack = vec![doc.resolve(root)];
    let mut seen = HashSet::new();
    let mut work = 0usize;
    while let Some(node) = stack.pop() {
        let Some(d) = node.as_dict() else { continue };
        if let Some(limits) = d.get(b"Limits").map(|v| doc.resolve(v))
            && let Some([a, b]) = limits.as_array().map(Vec::as_slice)
            && a.as_int().zip(b.as_int()).is_some_and(|(lo, hi)| key < lo || key > hi)
        {
            continue;
        }
        if let Some(nums) = d.get(b"Nums").map(|v| doc.resolve(v))
            && let Some(a) = nums.as_array()
        {
            work = work.saturating_add(a.len() / 2);
            if work > 1_000_000 {
                return Err(limit());
            }
            if let Some(pair) = a.as_chunks::<2>().0.iter().find(|p| p[0].as_int() == Some(key)) {
                return Ok(Some(doc.resolve(&pair[1])));
            }
        }
        if let Some(kids) = d.get(b"Kids").map(|v| doc.resolve(v))
            && let Some(a) = kids.as_array()
        {
            work = work.saturating_add(a.len());
            if work > 1_000_000 {
                return Err(limit());
            }
            stack.extend(a.iter().filter_map(Object::as_ref).filter(|r| seen.insert(*r)).map(|r| doc.get(r)));
        }
    }
    Ok(None)
}

/// Keep decoded metadata bounded, including shared indirect values expanded in several rows.
fn value_text(doc: &Document, o: &Object, budget: &mut usize, depth: usize) -> Result<String, EditError> {
    if depth > 16 || *budget == 0 {
        return Err(limit());
    }
    *budget -= 1;
    let v = doc.resolve(o);
    let s = match &*v {
        Object::String(s) => {
            if s.bytes.len() > (*budget).min(32768) {
                return Err(limit());
            }
            s.to_text()
        }
        Object::Name(n) => {
            if n.len() > (*budget).min(32768) {
                return Err(limit());
            }
            String::from_utf8_lossy(n).into_owned()
        }
        Object::Int(n) => n.to_string(),
        Object::Real(n) => n.to_string(),
        Object::Bool(b) => b.to_string(),
        Object::Null => "null".into(),
        Object::Array(a) => {
            let mut s = String::from("[");
            for (i, v) in a.iter().enumerate() {
                if i != 0 {
                    s.push_str(", ")
                }
                s.push_str(&value_text(doc, v, budget, depth + 1)?);
            }
            s.push(']');
            s
        }
        Object::Dict(d) => {
            let mut s = String::from("{");
            for (i, (k, v)) in d.iter().enumerate() {
                if k.len() > (*budget).min(32768) {
                    return Err(limit());
                }
                *budget -= k.len();
                if i != 0 {
                    s.push_str(", ")
                }
                s.push_str(&String::from_utf8_lossy(k));
                s.push_str(": ");
                s.push_str(&value_text(doc, v, budget, depth + 1)?);
            }
            s.push('}');
            s
        }
        Object::Stream(stream) => format!("PDF stream ({} bytes)", stream.raw.len()),
        Object::Ref(r) => format!("{} {} R", r.num, r.generation),
    };
    *budget = budget.checked_sub(s.len()).ok_or_else(limit)?;
    Ok(s)
}

/// Walk upward only until an element declares user properties. A child can inherit the
/// attribute dictionary of a group while retaining its own title.
fn properties(doc: &Document, owner: ObjRef, budget: &mut usize) -> Result<Option<ObjectData>, EditError> {
    let mut next = Some(owner);
    let mut seen = HashSet::new();
    let mut title = None;
    while let Some(r) = next {
        if !seen.insert(r) {
            break;
        }
        if seen.len() > 128 {
            return Err(limit());
        }
        let obj = doc.get(r);
        let Some(d) = obj.as_dict() else { break };
        if title.is_none()
            && let Some(t) = d.get(b"T")
        {
            title = Some(value_text(doc, t, budget, 0)?);
        }
        if let Some(a) = d.get(b"A").map(|a| doc.resolve(a)) {
            let attrs = a.as_array().map_or_else(|| std::slice::from_ref(&*a), Vec::as_slice);
            let mut rows = Vec::new();
            let mut found = false;
            for attr in attrs {
                *budget = budget.checked_sub(1).ok_or_else(limit)?;
                let a = doc.resolve(attr);
                let Some(d) = a.as_dict().filter(|d| d.name(b"O") == Some(b"UserProperties")) else {
                    continue;
                };
                found = true;
                let Some(p) = d.get(b"P").map(|v| doc.resolve(v)) else { continue };
                for v in p.as_array().into_iter().flatten() {
                    *budget = budget.checked_sub(1).ok_or_else(limit)?;
                    let v = doc.resolve(v);
                    let Some(v) = v.as_dict() else { continue };
                    if v.get(b"H").is_some_and(|h| matches!(&*doc.resolve(h), Object::Bool(true))) {
                        continue;
                    }
                    if let (Some(n), Some(raw)) = (v.get(b"N"), v.get(b"V")) {
                        let display = v.get(b"F").filter(|o| doc.resolve(o).as_string().is_some()).unwrap_or(raw);
                        rows.push((value_text(doc, n, budget, 0)?, value_text(doc, display, budget, 0)?));
                    }
                }
            }
            if found {
                return Ok(Some(ObjectData { title: title.unwrap_or_default(), properties: rows, bounds: [0.; 4] }));
            }
        }
        next = d.reference(b"P");
    }
    Ok(None)
}

struct Walk<'a> {
    doc: &'a Document,
    tree: Arc<Object>,
    entries: HashMap<ObjRef, Option<usize>>,
    page: PageObjectData,
    metadata_left: usize,
    geometry_left: usize,
    forms: crate::text::FormBudget,
    call_stack: Vec<ObjRef>,
}

impl Walk<'_> {
    fn owner(&mut self, r: ObjRef) -> Result<Option<usize>, EditError> {
        if let Some(i) = self.entries.get(&r) {
            return Ok(*i);
        }
        if self.entries.len() >= 16_384 {
            return Err(limit());
        }
        let object = properties(self.doc, r, &mut self.metadata_left)?;
        let index = object.map(|mut o| {
            let i = self.page.objects.len();
            o.bounds = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
            self.page.objects.push(o);
            i
        });
        self.entries.insert(r, index);
        Ok(index)
    }

    fn paint(&mut self, owner: usize, path: BezPath, fill: Option<bool>, stroke: Option<Pen>, state: &ImageState) -> Result<(), EditError> {
        if path.is_empty() {
            return Ok(());
        }
        let [a, b, c, d, _, _] = state.placement.matrix.0;
        let pad = stroke.as_ref().map_or(0., |pen| (pen.width * 0.5 * a.hypot(c).max(b.hypot(d))).max(0.5));
        let stroke = stroke.map(|mut pen| {
            let transform = Affine::new(state.placement.matrix.0);
            let inverse = if pen.width == 0. || transform.determinant() == 0. {
                pen.width = 1.;
                Affine::IDENTITY
            } else {
                transform.inverse()
            };
            (pen, inverse)
        });
        let b = path.bounding_box();
        let Some(bounds) = intersection([b.x0 - pad, b.y0 - pad, b.x1 + pad, b.y1 + pad], state.placement.clip) else { return Ok(()) };
        self.geometry_left = self.geometry_left.checked_sub(1 + path.elements().len() + state.placement.clips.len()).ok_or_else(limit)?;
        if let Some(o) = self.page.objects.get_mut(owner) {
            let b = &mut o.bounds;
            *b = [b[0].min(bounds[0]), b[1].min(bounds[1]), b[2].max(bounds[2]), b[3].max(bounds[3])];
        }
        self.page.paints.push(Paint { owner, bounds, path, fill, stroke, clips: state.placement.clips.clone() });
        Ok(())
    }

    fn walk(
        &mut self,
        ops: &[pdfcraft_content::Op],
        resources: &Dict,
        parents: Option<&[Object]>,
        inherited: Option<usize>,
        state: &mut ImageState,
        mut pen: Pen,
    ) -> Result<(), EditError> {
        let mut pens = Vec::new();
        let mut marks = Vec::new();
        let mut owner = inherited;
        let mut held = None;
        let props = crate::text::resource_dict(self.doc, resources, b"Properties", &mut held);
        let mut held_states = None;
        let ext_states = crate::text::resource_dict(self.doc, resources, b"ExtGState", &mut held_states);
        for op in ops {
            self.geometry_left = self.geometry_left.checked_sub(1).ok_or_else(limit)?;
            match op.op.as_slice() {
                b"BDC" | b"BMC" => {
                    marks.push(owner);
                    let attr = match op.operands.get(1) {
                        Some(Object::Name(n)) => props.and_then(|p| p.get(n)),
                        a => a,
                    };
                    let r = attr
                        .and_then(|o| self.doc.resolve(o).as_dict().and_then(|d| d.int(b"MCID")))
                        .and_then(|n| usize::try_from(n).ok())
                        .and_then(|i| parents?.get(i))
                        .and_then(Object::as_ref);
                    if let Some(r) = r {
                        owner = self.owner(r)?.or(owner)
                    }
                }
                b"EMC" => owner = marks.pop().unwrap_or(inherited),
                b"w" => {
                    if let Some(w) = op.num(0).filter(|w| w.is_finite() && *w >= 0.) {
                        pen.width = w;
                    }
                }
                b"d" => pen.set_dash(crate::text::dash_pattern(self.doc, op.operands.first(), op.operands.get(1))),
                b"gs" => {
                    if let Some(raw) = op.name(0).and_then(|n| ext_states?.get(n))
                        && let Some(gs) = self.doc.resolve(raw).as_dict()
                    {
                        if let Some(w) = gs.get(b"LW").and_then(|v| self.doc.resolve(v).as_f64()).filter(|w| w.is_finite() && *w >= 0.) {
                            pen.width = w;
                        }
                        if let Some(d) = gs.get(b"D").map(|v| self.doc.resolve(v))
                            && let Some(d) = d.as_array()
                        {
                            pen.set_dash(crate::text::dash_pattern(self.doc, d.first(), d.get(1)));
                        }
                    }
                }
                b"q" => pens.push(pen.clone()),
                b"Q" => {
                    if let Some(saved) = pens.pop() {
                        pen = saved;
                    }
                }
                b"Do" => {
                    if let Some(name) = op.name(0)
                        && let Some(form) =
                            crate::text::form_call(self.doc, resources, name, state.placement.matrix, &self.call_stack, &mut self.forms)
                        && let Some(r) = form.obj
                    {
                        if !form.decoded {
                            return Err(EditError::Invalid("could not decode a form for object inspection".into()));
                        }
                        let content = pdfcraft_content::parse(&form.data);
                        if content.skipped != 0 || content.ambiguous_images != 0 {
                            return Err(EditError::Invalid("could not read a form for object inspection".into()));
                        }
                        let stream = self.doc.resolve(&Object::Ref(r));
                        let d = stream.as_dict();
                        let parents = d
                            .and_then(|d| d.get(b"StructParents"))
                            .and_then(|v| self.doc.resolve(v).as_int())
                            .map(|k| parent_array(self.doc, &self.tree, k))
                            .transpose()?
                            .flatten();
                        let mut clips = state.placement.clips.clone();
                        let clip = d
                            .and_then(|d| d.get(b"BBox"))
                            .map(|o| self.doc.resolve(o))
                            .and_then(|a| {
                                let [a, b, c, d] = a.as_array()?.as_slice() else {
                                    return None;
                                };
                                let number = |n: &Object| self.doc.resolve(n).as_f64().filter(|v| v.is_finite());
                                let (l, b, r, t) = (number(a)?, number(b)?, number(c)?, number(d)?);
                                // The axis-aligned bounds alone include unpainted corners of a
                                // rotated or sheared form. Keep its actual outline for hit testing.
                                let mut path = BezPath::new();
                                path.move_to(form.ctm.apply(l, b));
                                path.line_to(form.ctm.apply(r, b));
                                path.line_to(form.ctm.apply(r, t));
                                path.line_to(form.ctm.apply(l, t));
                                path.close_path();
                                clips.push(ClipPath { path: Arc::new(path), even_odd: false, app_crop: false });
                                Some(form.ctm.bbox([l, b, r, t]))
                            })
                            .map_or(state.placement.clip, |b| intersection(state.placement.clip, b).unwrap_or_default());
                        let mut inner = ImageState::new(form.ctm, clip, clips);
                        self.call_stack.push(r);
                        self.walk(
                            &content.ops,
                            form.resources(resources),
                            parents.as_deref().and_then(Object::as_array).map(Vec::as_slice),
                            owner,
                            &mut inner,
                            pen.clone(),
                        )?;
                        self.call_stack.pop();
                    }
                }
                b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" | b"S" | b"s" => {
                    if let Some(owner) = owner {
                        let fill = (!matches!(op.op.as_slice(), b"S" | b"s")).then(|| op.op.ends_with(b"*"));
                        let mut path = state.path.clone();
                        if matches!(op.op.as_slice(), b"s" | b"b" | b"b*") && !path.is_empty() {
                            path.close_path()
                        }
                        let stroke = (!matches!(op.op.as_slice(), b"f" | b"F" | b"f*")).then(|| pen.clone());
                        self.paint(owner, path, fill, stroke, state)?;
                    }
                }
                _ => {}
            }
            state.apply(op)?;
        }
        Ok(())
    }
}

/// Visible properties and selectable vector paints in page content order.
pub fn page_object_data(doc: &Document, page: usize) -> Result<PageObjectData, EditError> {
    let page = page_of(doc, page)?;
    if !has_object_data(doc) {
        return Ok(PageObjectData::default());
    }
    let cat = doc.root().map(|r| doc.get(r));
    let tree = cat.as_deref().and_then(Object::as_dict).and_then(|d| d.get(b"StructTreeRoot")).map(|r| doc.resolve(r));
    let Some(tree) = tree.as_deref().and_then(Object::as_dict).and_then(|d| d.get(b"ParentTree")).map(|r| doc.resolve(r)) else {
        return Ok(PageObjectData::default());
    };
    let parents = page.dict.get(b"StructParents").and_then(|v| doc.resolve(v).as_int()).map(|k| parent_array(doc, &tree, k)).transpose()?.flatten();
    let resources = page.dict.get(b"Resources").map(|r| doc.resolve(r));
    let empty = Dict::new();
    let mut decode = pdfcraft_cos::DecodeBudget::page();
    let streams = content_streams_within(doc, &page.dict, &mut decode)?;
    if streams.iter().any(|s| s.read != crate::text::Read::Whole) {
        return Err(EditError::Invalid("could not decode all page content for object inspection".into()));
    }
    let content = joined(&streams).parse();
    if content.skipped != 0 || content.ambiguous_images != 0 {
        return Err(EditError::Invalid("could not read the page content for object inspection".into()));
    }
    let mut walk = Walk {
        doc,
        tree,
        entries: HashMap::new(),
        page: PageObjectData::default(),
        metadata_left: 4 << 20,
        geometry_left: 1_000_000,
        forms: crate::text::FormBudget::new(decode),
        call_stack: Vec::new(),
    };
    let mut state = ImageState::new(Matrix::IDENTITY, page.crop(doc), Vec::new());
    walk.walk(
        &content.ops,
        resources.as_deref().and_then(Object::as_dict).unwrap_or(&empty),
        parents.as_deref().and_then(Object::as_array).map(Vec::as_slice),
        None,
        &mut state,
        Pen { width: 1., dash: Arc::default(), phase: 0. },
    )?;
    if walk.forms.truncated {
        return Err(limit());
    }
    // Marked text or an entirely clipped object can own attributes without painting
    // any selectable vector. Remove such entries and keep paint indexes in step.
    let mut indexes = Vec::with_capacity(walk.page.objects.len());
    let mut count = 0;
    walk.page.objects.retain(|object| {
        indexes.push(count);
        let visible = object.bounds[0].is_finite();
        count += usize::from(visible);
        visible
    });
    for paint in &mut walk.page.paints {
        paint.owner = indexes[paint.owner];
    }
    Ok(walk.page)
}
