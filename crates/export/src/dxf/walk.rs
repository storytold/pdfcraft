//! Bounded traversal of PDF page content streams and Form XObjects for vector/DXF export.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use pdfcraft_content::{Matrix, Op, ops};
use pdfcraft_cos::{DecodeBudget, Dict, Document, ObjRef, Object};
use pdfcraft_fonts::pdf::Metrics;

/// Maximum Form XObject nesting depth (matches PDF renderer caps).
pub(crate) const MAX_DEPTH: usize = 32;
/// Maximum graphics state (`q`/`Q`) nesting depth.
pub(crate) const MAX_STACK: usize = 256;
/// Maximum marked-content (`BDC`/`BMC`/`EMC`) nesting depth.
const MAX_MC_DEPTH: usize = 256;
/// Maximum captured text runs per page when text extraction is enabled.
const MAX_TEXT_RUNS: usize = 100_000;

/// 2D point in display space (PDF points, origin bottom-left of page, y-up).
pub(crate) type Pt = [f64; 2];

/// One path segment starting from the previous point.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Seg {
    Line(Pt),
    Cubic(Pt, Pt, Pt),
}

/// A painted subpath in display space with resolved layer and style metadata.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Subpath {
    pub start: Pt,
    pub segments: Vec<Seg>,
    pub closed: bool,
    pub layer: String,
    pub color: Option<[u8; 3]>,
    pub line_width_pt: Option<f64>,
}

/// A captured PDF text run in display space.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TextRun {
    pub position: Pt,
    pub height_pt: f64,
    pub rotation_deg: f64,
    pub text: String,
    pub layer: String,
    pub color: Option<[u8; 3]>,
}

/// Result of walking a page's content streams and nested Form XObjects.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Walked {
    pub subpaths: Vec<Subpath>,
    pub text_runs: Vec<TextRun>,
    pub layers: Vec<String>,
    pub skipped_text: usize,
    pub skipped_images: usize,
    pub unreadable_streams: usize,
    pub truncated: bool,
}

#[derive(Clone)]
struct Gs {
    ctm: Matrix,
    stroke_rgb: Option<[u8; 3]>,
    fill_rgb: Option<[u8; 3]>,
    line_width: f64,
}

impl Gs {
    fn new(ctm: Matrix) -> Self {
        Self { ctm, stroke_rgb: None, fill_rgb: None, line_width: 1.0 }
    }
}

#[derive(Clone)]
struct TextState {
    in_text: bool,
    tm: Matrix,
    tlm: Matrix,
    font: Option<Arc<Metrics>>,
    font_size: f64,
    leading: f64,
    h_scale: f64,
    char_spacing: f64,
    word_spacing: f64,
    rise: f64,
}

impl Default for TextState {
    fn default() -> Self {
        Self {
            in_text: false,
            tm: Matrix::IDENTITY,
            tlm: Matrix::IDENTITY,
            font: None,
            font_size: 0.0,
            leading: 0.0,
            h_scale: 1.0,
            char_spacing: 0.0,
            word_spacing: 0.0,
            rise: 0.0,
        }
    }
}

struct PendingSubpath {
    start: Pt,
    current: Pt,
    segments: Vec<Seg>,
    closed: bool,
}

#[derive(Default)]
struct PathBuilder {
    subpaths: Vec<PendingSubpath>,
    current_point: Option<Pt>,
}

impl PathBuilder {
    fn move_to(&mut self, p: Pt) {
        self.subpaths.push(PendingSubpath { start: p, current: p, segments: Vec::new(), closed: false });
        self.current_point = Some(p);
    }

    fn line_to(&mut self, p: Pt) {
        let Some(sub) = self.subpaths.last_mut() else {
            return;
        };
        sub.segments.push(Seg::Line(p));
        sub.current = p;
        self.current_point = Some(p);
    }

    fn cubic_to(&mut self, c1: Pt, c2: Pt, end: Pt) {
        let Some(sub) = self.subpaths.last_mut() else {
            return;
        };
        sub.segments.push(Seg::Cubic(c1, c2, end));
        sub.current = end;
        self.current_point = Some(end);
    }

    fn close_subpath(&mut self) {
        if let Some(sub) = self.subpaths.last_mut() {
            sub.closed = true;
            let start = sub.start;
            sub.current = start;
            self.current_point = Some(start);
        }
    }

    fn take(&mut self) -> Vec<PendingSubpath> {
        self.current_point = None;
        std::mem::take(&mut self.subpaths)
    }

    fn clear(&mut self) {
        self.subpaths.clear();
        self.current_point = None;
    }

    fn segment_count(&self) -> usize {
        self.subpaths.iter().map(|s| s.segments.len() + usize::from(s.closed)).sum()
    }
}

/// Walk `contents` of a page starting from `initial` (user space → display space), keeping at
/// most `max_segments` painted segments and optionally capturing text runs.
pub(crate) fn walk(
    doc: &Document,
    contents: &Object,
    resources: &Dict,
    initial: Matrix,
    max_segments: usize,
    budget: DecodeBudget,
    capture_text: bool,
) -> Walked {
    let mut w = Walker {
        doc,
        budget,
        seen_forms: HashSet::new(),
        seen_layers: HashSet::new(),
        fonts: HashMap::new(),
        mc_layers: Vec::new(),
        path: PathBuilder::default(),
        out: Walked::default(),
        max_segments,
        segments_used: 0,
        capture_text,
    };
    if let Some(data) = w.decode_contents(contents) {
        let mut gs = Gs::new(initial);
        w.walk_stream(&data, resources, &mut gs, 0);
    }
    w.out
}

struct Walker<'a> {
    doc: &'a Document,
    budget: DecodeBudget,
    seen_forms: HashSet<ObjRef>,
    seen_layers: HashSet<String>,
    fonts: HashMap<ObjRef, Arc<Metrics>>,
    mc_layers: Vec<Option<String>>,
    path: PathBuilder,
    out: Walked,
    max_segments: usize,
    segments_used: usize,
    capture_text: bool,
}

impl<'a> Walker<'a> {
    fn active_layer(&self) -> &str {
        self.mc_layers.iter().rev().find_map(|layer| layer.as_deref()).unwrap_or("0")
    }

    fn record_layer(&mut self, layer: &str) {
        if layer != "0" && !self.seen_layers.contains(layer) {
            self.seen_layers.insert(layer.to_string());
            self.out.layers.push(layer.to_string());
        }
    }

    fn remaining_budget(&self) -> usize {
        self.max_segments.saturating_sub(self.segments_used).saturating_sub(self.path.segment_count())
    }

    fn has_room(&self, needed: usize) -> bool {
        self.segments_used.saturating_add(self.path.segment_count()).saturating_add(needed) <= self.max_segments
    }

    fn decode_stream_entry(&mut self, obj: &Object) -> Option<Vec<u8>> {
        let resolved = self.doc.resolve(obj);
        let Object::Stream(stream) = &*resolved else {
            return None;
        };
        let refused_before = self.budget.refused();
        match self.budget.decode_strict(self.doc, stream) {
            Ok(bytes) => Some(bytes),
            Err(_) => {
                if self.budget.refused() > refused_before {
                    self.out.truncated = true;
                } else {
                    self.out.unreadable_streams += 1;
                }
                None
            }
        }
    }

    fn decode_contents(&mut self, contents: &Object) -> Option<Vec<u8>> {
        let resolved = self.doc.resolve(contents);
        match &*resolved {
            Object::Stream(stream) => {
                let refused_before = self.budget.refused();
                match self.budget.decode_strict(self.doc, stream) {
                    Ok(bytes) => Some(bytes),
                    Err(_) => {
                        if self.budget.refused() > refused_before {
                            self.out.truncated = true;
                        } else {
                            self.out.unreadable_streams += 1;
                        }
                        None
                    }
                }
            }
            Object::Array(items) => {
                let mut combined = Vec::new();
                for item in items {
                    if self.out.truncated {
                        break;
                    }
                    if let Some(chunk) = self.decode_stream_entry(item) {
                        if !combined.is_empty() {
                            combined.push(b'\n');
                        }
                        combined.extend_from_slice(&chunk);
                    }
                }
                (!combined.is_empty()).then_some(combined)
            }
            _ => None,
        }
    }

    fn walk_stream(&mut self, data: &[u8], resources: &Dict, gs: &mut Gs, depth: usize) {
        let mut stack: Vec<Gs> = Vec::new();
        let mut ts = TextState::default();
        let mc_base = self.mc_layers.len();
        let inline_ops = ops(data);
        for op in inline_ops {
            if self.out.truncated {
                break;
            }
            self.handle_op(&op, resources, gs, &mut stack, &mut ts, depth);
        }
        self.mc_layers.truncate(mc_base);
    }

    fn handle_op(&mut self, op: &Op, resources: &Dict, gs: &mut Gs, stack: &mut Vec<Gs>, ts: &mut TextState, depth: usize) {
        match op.op.as_slice() {
            b"q" => {
                if stack.len() >= MAX_STACK {
                    self.out.truncated = true;
                    return;
                }
                stack.push(gs.clone());
            }
            b"Q" => {
                if let Some(saved) = stack.pop() {
                    *gs = saved;
                }
            }
            b"cm" => {
                if let Some(m) = Matrix::from_operands(&op.operands)
                    && m.0.iter().all(|v| v.is_finite())
                {
                    gs.ctm = m.then(&gs.ctm);
                }
            }
            b"w" => {
                if let Some(w) = op.num_back(0).filter(|w| w.is_finite() && *w >= 0.0) {
                    gs.line_width = w;
                }
            }
            b"gs" => {
                if let Some(name) = op.last_name() {
                    apply_ext_gstate(self.doc, resources, name, gs);
                }
            }
            b"G" => {
                if let Some(g) = op.num_back(0).filter(|v| v.is_finite()) {
                    gs.stroke_rgb = Some([gray_u8(g); 3]);
                }
            }
            b"g" => {
                if let Some(g) = op.num_back(0).filter(|v| v.is_finite()) {
                    gs.fill_rgb = Some([gray_u8(g); 3]);
                }
            }
            b"RG" => {
                if let Some([r, g, b]) = op.nums::<3>()
                    && [r, g, b].iter().all(|v| v.is_finite())
                {
                    gs.stroke_rgb = Some([chan_u8(r), chan_u8(g), chan_u8(b)]);
                }
            }
            b"rg" => {
                if let Some([r, g, b]) = op.nums::<3>()
                    && [r, g, b].iter().all(|v| v.is_finite())
                {
                    gs.fill_rgb = Some([chan_u8(r), chan_u8(g), chan_u8(b)]);
                }
            }
            b"K" => {
                if let Some([c, m, y, k]) = op.nums::<4>()
                    && [c, m, y, k].iter().all(|v| v.is_finite())
                {
                    gs.stroke_rgb = Some(cmyk_to_rgb(c, m, y, k));
                }
            }
            b"k" => {
                if let Some([c, m, y, k]) = op.nums::<4>()
                    && [c, m, y, k].iter().all(|v| v.is_finite())
                {
                    gs.fill_rgb = Some(cmyk_to_rgb(c, m, y, k));
                }
            }
            b"m" => self.op_move(op, gs),
            b"l" => self.op_line(op, gs),
            b"c" => self.op_cubic(op, gs),
            b"v" => self.op_curve_v(op, gs),
            b"y" => self.op_curve_y(op, gs),
            b"h" => self.path.close_subpath(),
            b"re" => self.op_rect(op, gs),
            b"S" => self.flush_path(gs, false, true, false),
            b"s" => {
                self.path.close_subpath();
                self.flush_path(gs, false, true, false);
            }
            b"f" | b"F" | b"f*" => self.flush_path(gs, true, false, true),
            b"B" | b"B*" => self.flush_path(gs, true, true, true),
            b"b" | b"b*" => {
                self.path.close_subpath();
                self.flush_path(gs, true, true, true);
            }
            b"n" => self.path.clear(),
            b"BDC" => {
                if self.mc_layers.len() < MAX_MC_DEPTH {
                    let layer = resolve_ocg_layer(self.doc, resources, op);
                    if let Some(name) = &layer {
                        self.record_layer(name);
                    }
                    self.mc_layers.push(layer);
                }
            }
            b"BMC" => {
                if self.mc_layers.len() < MAX_MC_DEPTH {
                    self.mc_layers.push(None);
                }
            }
            b"EMC" => {
                self.mc_layers.pop();
            }
            b"Do" => {
                if let Some(name) = op.last_name() {
                    self.handle_do(name, resources, gs, depth);
                }
            }
            b"BI" => self.out.skipped_images += 1,
            b"BT" | b"ET" | b"Tf" | b"Tm" | b"Td" | b"TD" | b"T*" | b"TL" | b"Tz" | b"Tc" | b"Tw" | b"Ts" | b"Tj" | b"TJ" | b"'" | b"\"" => {
                self.handle_text_op(op, resources, gs, ts);
            }
            _ => {}
        }
    }

    fn map_point(ctm: &Matrix, x: f64, y: f64) -> Option<Pt> {
        let (dx, dy) = ctm.apply(x, y);
        (dx.is_finite() && dy.is_finite()).then_some([dx, dy])
    }

    fn op_move(&mut self, op: &Op, gs: &Gs) {
        if !self.has_room(1) {
            self.out.truncated = true;
            return;
        }
        if let Some([x, y]) = op.nums::<2>()
            && x.is_finite()
            && y.is_finite()
            && let Some(p) = Self::map_point(&gs.ctm, x, y)
        {
            self.path.move_to(p);
        }
    }

    fn op_line(&mut self, op: &Op, gs: &Gs) {
        if !self.has_room(1) {
            self.out.truncated = true;
            return;
        }
        if let Some([x, y]) = op.nums::<2>()
            && x.is_finite()
            && y.is_finite()
            && let Some(p) = Self::map_point(&gs.ctm, x, y)
        {
            self.path.line_to(p);
        }
    }

    fn op_cubic(&mut self, op: &Op, gs: &Gs) {
        if !self.has_room(1) {
            self.out.truncated = true;
            return;
        }
        if let Some([x1, y1, x2, y2, x3, y3]) = op.nums::<6>()
            && [x1, y1, x2, y2, x3, y3].iter().all(|v| v.is_finite())
            && self.path.current_point.is_some()
            && let (Some(c1), Some(c2), Some(end)) =
                (Self::map_point(&gs.ctm, x1, y1), Self::map_point(&gs.ctm, x2, y2), Self::map_point(&gs.ctm, x3, y3))
        {
            self.path.cubic_to(c1, c2, end);
        }
    }

    fn op_curve_v(&mut self, op: &Op, gs: &Gs) {
        if !self.has_room(1) {
            self.out.truncated = true;
            return;
        }
        if let Some([x2, y2, x3, y3]) = op.nums::<4>()
            && [x2, y2, x3, y3].iter().all(|v| v.is_finite())
            && let Some(cur) = self.path.current_point
            && let (Some(c2), Some(end)) = (Self::map_point(&gs.ctm, x2, y2), Self::map_point(&gs.ctm, x3, y3))
        {
            self.path.cubic_to(cur, c2, end);
        }
    }

    fn op_curve_y(&mut self, op: &Op, gs: &Gs) {
        if !self.has_room(1) {
            self.out.truncated = true;
            return;
        }
        if let Some([x1, y1, x3, y3]) = op.nums::<4>()
            && [x1, y1, x3, y3].iter().all(|v| v.is_finite())
            && self.path.current_point.is_some()
            && let (Some(c1), Some(end)) = (Self::map_point(&gs.ctm, x1, y1), Self::map_point(&gs.ctm, x3, y3))
        {
            self.path.cubic_to(c1, end, end);
        }
    }

    fn op_rect(&mut self, op: &Op, gs: &Gs) {
        if self.remaining_budget() < 4 {
            self.out.truncated = true;
            return;
        }
        if let Some([x, y, w, h]) = op.nums::<4>()
            && [x, y, w, h].iter().all(|v| v.is_finite())
            && let (Some(p0), Some(p1), Some(p2), Some(p3)) = (
                Self::map_point(&gs.ctm, x, y),
                Self::map_point(&gs.ctm, x + w, y),
                Self::map_point(&gs.ctm, x + w, y + h),
                Self::map_point(&gs.ctm, x, y + h),
            )
        {
            self.path.move_to(p0);
            self.path.line_to(p1);
            self.path.line_to(p2);
            self.path.line_to(p3);
            self.path.close_subpath();
        }
    }

    fn flush_path(&mut self, gs: &Gs, close_all: bool, stroked: bool, filled: bool) {
        let layer = self.active_layer().to_string();
        let color = if stroked {
            gs.stroke_rgb.or(gs.fill_rgb)
        } else if filled {
            gs.fill_rgb
        } else {
            None
        };
        let line_width_pt = stroked.then_some(gs.line_width);
        let subs = self.path.take();
        for mut sub in subs {
            if sub.segments.is_empty() {
                continue;
            }
            if close_all {
                sub.closed = true;
            }
            let cost = sub.segments.len() + usize::from(sub.closed);
            if self.segments_used.saturating_add(cost) > self.max_segments {
                self.out.truncated = true;
                return;
            }
            self.segments_used += cost;
            self.out.subpaths.push(Subpath {
                start: sub.start,
                segments: sub.segments,
                closed: sub.closed,
                layer: layer.clone(),
                color,
                line_width_pt,
            });
        }
    }

    fn handle_do(&mut self, name: &[u8], resources: &Dict, gs: &Gs, depth: usize) {
        let Some(xobjects_obj) = resources.get(b"XObject") else {
            return;
        };
        let xobjects = self.doc.resolve(xobjects_obj);
        let Some(entry) = xobjects.as_dict().and_then(|d| d.get(name)) else {
            return;
        };
        let form_ref = match entry {
            Object::Ref(r) => Some(*r),
            _ => None,
        };
        let resolved = self.doc.resolve(entry);
        let Object::Stream(stream) = &*resolved else {
            return;
        };
        let subtype = stream.dict.get(b"Subtype").map(|o| self.doc.resolve(o));
        let subtype_name = subtype.as_deref().and_then(Object::as_name);
        if subtype_name == Some(b"Image") {
            self.out.skipped_images += 1;
            return;
        }
        if subtype_name != Some(b"Form") {
            return;
        }
        // Check cycle set before consuming Form XObject depth or DecodeBudget (#8741 review note #4).
        if let Some(r) = form_ref
            && self.seen_forms.contains(&r)
        {
            return;
        }
        if depth >= MAX_DEPTH || !self.budget.enter_form() {
            self.out.truncated = true;
            return;
        }
        let refused_before = self.budget.refused();
        let Ok(data) = self.budget.decode_strict(self.doc, stream) else {
            if self.budget.refused() > refused_before {
                self.out.truncated = true;
            } else {
                self.out.unreadable_streams += 1;
            }
            return;
        };
        let form_matrix = matrix_from_dict(self.doc, &stream.dict);
        let sub_res_owned = stream.dict.get(b"Resources").map(|o| self.doc.resolve(o));
        let sub_resources = sub_res_owned.as_deref().and_then(Object::as_dict).unwrap_or(resources);
        let form_oc_layer = resolve_dict_ocg_layer(self.doc, stream.dict.get(b"OC"));
        if let Some(layer) = &form_oc_layer {
            self.record_layer(layer);
            if self.mc_layers.len() < MAX_MC_DEPTH {
                self.mc_layers.push(Some(layer.clone()));
            }
        }
        if let Some(r) = form_ref {
            self.seen_forms.insert(r);
        }
        let mut sub_gs = gs.clone();
        sub_gs.ctm = form_matrix.then(&gs.ctm);
        self.walk_stream(&data, sub_resources, &mut sub_gs, depth + 1);
        if let Some(r) = form_ref {
            self.seen_forms.remove(&r);
        }
        if form_oc_layer.is_some() {
            self.mc_layers.pop();
        }
    }

    fn handle_text_op(&mut self, op: &Op, resources: &Dict, gs: &Gs, ts: &mut TextState) {
        match op.op.as_slice() {
            b"BT" => {
                ts.in_text = true;
                ts.tm = Matrix::IDENTITY;
                ts.tlm = Matrix::IDENTITY;
            }
            b"ET" => ts.in_text = false,
            b"Tf" => {
                if let Some(size) = op.num_back(0).filter(|s| s.is_finite()) {
                    ts.font_size = size;
                }
                if self.capture_text
                    && let Some(name) = op.name_back(1)
                {
                    ts.font = self.load_font(resources, name);
                }
            }
            b"Tm" => {
                if let Some(m) = Matrix::from_operands(&op.operands)
                    && m.0.iter().all(|v| v.is_finite())
                {
                    ts.tm = m;
                    ts.tlm = m;
                }
            }
            b"Td" => {
                if let Some([tx, ty]) = op.nums::<2>()
                    && tx.is_finite()
                    && ty.is_finite()
                {
                    ts.tlm = Matrix::translate(tx, ty).then(&ts.tlm);
                    ts.tm = ts.tlm;
                }
            }
            b"TD" => {
                if let Some([tx, ty]) = op.nums::<2>()
                    && tx.is_finite()
                    && ty.is_finite()
                {
                    ts.leading = -ty;
                    ts.tlm = Matrix::translate(tx, ty).then(&ts.tlm);
                    ts.tm = ts.tlm;
                }
            }
            b"T*" => {
                ts.tlm = Matrix::translate(0.0, -ts.leading).then(&ts.tlm);
                ts.tm = ts.tlm;
            }
            b"TL" => {
                if let Some(l) = op.num_back(0).filter(|v| v.is_finite()) {
                    ts.leading = l;
                }
            }
            b"Tz" => {
                if let Some(z) = op.num_back(0).filter(|v| v.is_finite()) {
                    ts.h_scale = z / 100.0;
                }
            }
            b"Tc" => {
                if let Some(c) = op.num_back(0).filter(|v| v.is_finite()) {
                    ts.char_spacing = c;
                }
            }
            b"Tw" => {
                if let Some(w) = op.num_back(0).filter(|v| v.is_finite()) {
                    ts.word_spacing = w;
                }
            }
            b"Ts" => {
                if let Some(r) = op.num_back(0).filter(|v| v.is_finite()) {
                    ts.rise = r;
                }
            }
            b"Tj" | b"TJ" | b"'" | b"\"" => self.capture_text_show(op, gs, ts),
            _ => {}
        }
    }

    fn load_font(&mut self, resources: &Dict, name: &[u8]) -> Option<Arc<Metrics>> {
        let fonts_obj = resources.get(b"Font")?;
        let fonts_dict = self.doc.resolve(fonts_obj);
        let entry = fonts_dict.as_dict()?.get(name)?;
        if let Object::Ref(r) = entry
            && let Some(cached) = self.fonts.get(r)
        {
            return Some(Arc::clone(cached));
        }
        let resolved = self.doc.resolve(entry);
        let dict = resolved.as_dict()?;
        let metrics = Arc::new(Metrics::from_dict_within(self.doc, dict, &mut self.budget));
        if let Object::Ref(r) = entry {
            self.fonts.insert(*r, Arc::clone(&metrics));
        }
        Some(metrics)
    }

    fn capture_text_show(&mut self, op: &Op, gs: &Gs, ts: &mut TextState) {
        if !ts.in_text {
            return;
        }
        if !self.capture_text {
            self.out.skipped_text += 1;
            return;
        }
        if self.out.text_runs.len() >= MAX_TEXT_RUNS {
            self.out.truncated = true;
            return;
        }
        if op.is("\"")
            && let (Some(aw), Some(ac)) = (op.num(0), op.num(1))
        {
            ts.word_spacing = aw;
            ts.char_spacing = ac;
        }
        if matches!(op.op.as_slice(), b"'" | b"\"") {
            ts.tlm = Matrix::translate(0.0, -ts.leading).then(&ts.tlm);
            ts.tm = ts.tlm;
        }
        let trm = ts.tm.then(&gs.ctm);
        let (x0, y0) = trm.apply(0.0, ts.rise);
        let (ux, uy) = trm.apply(1.0, ts.rise);
        let (vx, vy) = trm.apply(0.0, ts.rise + 1.0);
        if ![x0, y0, ux, uy, vx, vy].iter().all(|v| v.is_finite()) {
            return;
        }
        let height_pt = ((vx - x0).hypot(vy - y0) * ts.font_size).abs();
        let rotation_deg = (uy - y0).atan2(ux - x0).to_degrees().rem_euclid(360.0);
        let (text, dx) = decode_text_operands(op, ts);
        ts.tm = Matrix::translate(dx, 0.0).then(&ts.tm);
        let trimmed = text.trim();
        if trimmed.is_empty() || height_pt <= 0.0 {
            return;
        }
        self.out.text_runs.push(TextRun {
            position: [x0, y0],
            height_pt,
            rotation_deg,
            text: trimmed.to_string(),
            layer: self.active_layer().to_string(),
            color: gs.fill_rgb.or(gs.stroke_rgb),
        });
    }
}

fn decode_text_operands(op: &Op, ts: &TextState) -> (String, f64) {
    let items: Vec<&Object> = match op.op.as_slice() {
        b"TJ" => op.operands.last().and_then(Object::as_array).map(|a| a.iter().collect()).unwrap_or_default(),
        _ => op.operands.last().into_iter().collect(),
    };
    let mut text = String::new();
    let mut dx = 0.0;
    for item in items {
        match item {
            Object::String(s) => {
                if let Some(m) = &ts.font {
                    let mut decoded = m.decode(&s.bytes);
                    if decoded.is_empty() && !s.bytes.is_empty() {
                        decoded = s.to_text();
                    }
                    text.push_str(&decoded);
                    for (code, len) in m.codes(&s.bytes) {
                        let sp = ts.char_spacing + if m.is_space(code, len) { ts.word_spacing } else { 0.0 };
                        dx += (m.width(code) * ts.font_size + sp) * ts.h_scale;
                    }
                } else {
                    text.push_str(&s.to_text());
                    dx += s.bytes.len() as f64 * 0.5 * ts.font_size * ts.h_scale;
                }
            }
            other => {
                if let Some(n) = other.as_f64().filter(|v| v.is_finite()) {
                    let gap = -n / 1000.0 * ts.font_size * ts.h_scale;
                    if gap > ts.font_size.abs() * 0.25 && !text.is_empty() && !text.ends_with(' ') {
                        text.push(' ');
                    }
                    dx += gap;
                }
            }
        }
    }
    (text, dx)
}

fn chan_u8(v: f64) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

fn gray_u8(v: f64) -> u8 {
    chan_u8(v)
}

fn cmyk_to_rgb(c: f64, m: f64, y: f64, k: f64) -> [u8; 3] {
    let (c, m, y, k) = (c.clamp(0.0, 1.0), m.clamp(0.0, 1.0), y.clamp(0.0, 1.0), k.clamp(0.0, 1.0));
    [chan_u8((1.0 - c) * (1.0 - k)), chan_u8((1.0 - m) * (1.0 - k)), chan_u8((1.0 - y) * (1.0 - k))]
}

fn matrix_from_dict(doc: &Document, dict: &Dict) -> Matrix {
    let Some(obj) = dict.get(b"Matrix") else {
        return Matrix::IDENTITY;
    };
    let resolved = doc.resolve(obj);
    let Some(arr) = resolved.as_array() else {
        return Matrix::IDENTITY;
    };
    let vals: Vec<f64> = arr.iter().filter_map(|o| doc.resolve(o).as_f64()).collect();
    if vals.len() == 6 && vals.iter().all(|v| v.is_finite()) {
        Matrix([vals[0], vals[1], vals[2], vals[3], vals[4], vals[5]])
    } else {
        Matrix::IDENTITY
    }
}

fn apply_ext_gstate(doc: &Document, resources: &Dict, name: &[u8], gs: &mut Gs) {
    let Some(states_obj) = resources.get(b"ExtGState") else {
        return;
    };
    let states = doc.resolve(states_obj);
    let Some(entry) = states.as_dict().and_then(|d| d.get(name)) else {
        return;
    };
    let state = doc.resolve(entry);
    let Some(dict) = state.as_dict() else {
        return;
    };
    if let Some(lw) = dict.get(b"LW").map(|o| doc.resolve(o)).and_then(|o| o.as_f64()).filter(|v| v.is_finite() && *v >= 0.0) {
        gs.line_width = lw;
    }
}

fn resolve_ocg_layer(doc: &Document, resources: &Dict, op: &Op) -> Option<String> {
    if op.name(0) != Some(b"OC") {
        return None;
    }
    let prop = op.operands.get(1)?;
    match prop {
        Object::Name(prop_name) => {
            let props = resources.get(b"Properties").map(|v| doc.resolve(v))?;
            let entry = props.as_dict()?.get(prop_name)?;
            resolve_dict_ocg_layer(doc, Some(entry))
        }
        other => resolve_dict_ocg_layer(doc, Some(other)),
    }
}

fn resolve_dict_ocg_layer(doc: &Document, entry: Option<&Object>) -> Option<String> {
    let obj = doc.resolve(entry?);
    let dict = obj.as_dict()?;
    if let Some(name) = read_name_entry(doc, dict) {
        return Some(name);
    }
    // Optional Content Membership Dictionary (/Type /OCMD) referencing /OCGs.
    if let Some(ocgs) = dict.get(b"OCGs").map(|o| doc.resolve(o)) {
        if let Some(first) = ocgs.as_array().and_then(|a| a.first())
            && let Some(first_dict) = doc.resolve(first).as_dict()
            && let Some(name) = read_name_entry(doc, first_dict)
        {
            return Some(name);
        }
        if let Some(single_dict) = ocgs.as_dict()
            && let Some(name) = read_name_entry(doc, single_dict)
        {
            return Some(name);
        }
    }
    None
}

fn read_name_entry(doc: &Document, dict: &Dict) -> Option<String> {
    let val = dict.get(b"Name").map(|o| doc.resolve(o))?;
    let raw = match &*val {
        Object::String(s) => s.to_text(),
        Object::Name(n) => String::from_utf8_lossy(n).into_owned(),
        _ => return None,
    };
    sanitize_layer_name(&raw)
}

/// Sanitize an OCG name for use as a valid DXF layer table name.
pub(crate) fn sanitize_layer_name(raw: &str) -> Option<String> {
    let cleaned: String = raw
        .trim()
        .chars()
        .map(|c| if c.is_control() || matches!(c, '<' | '>' | '/' | '\\' | '"' | ':' | ';' | '?' | '*' | '|' | '=' | '`') { '_' } else { c })
        .take(255)
        .collect();
    let trimmed = cleaned.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}
