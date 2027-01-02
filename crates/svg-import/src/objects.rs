// Portions adapted from pdfcer (https://github.com/KenM76/pdfcer). Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.
// Source: pdfcer svg_import/objects.rs
//! The importer's local object table and the per-form content writer.

use std::collections::HashMap;

use craft_svg::tree::usvg::Transform;
use craft_svg::tree::usvg::tiny_skia_path::{Path, PathSegment, Point};
use pdfcraft_cos::{Dict, ObjRef, Object, Stream};

use super::{MAX_CONTENT_BYTES, MAX_OBJECTS, SvgImportError};

/// How deep [`weight`] follows nested arrays and dictionaries; deeper counts as one scalar.
const MAX_WEIGHT_DEPTH: usize = 64;

/// The local object table plus the running output budget. Objects are numbered
/// `index + 1` and renumbered into a document at the end (see `ImportedSvg::add_to`).
#[derive(Debug, Default)]
pub(super) struct ObjectTable {
    pub(super) objects: Vec<Object>,
    pub(super) bytes: usize,
}

impl ObjectTable {
    /// Add `obj`, charging [`weight`] (an estimate of the bytes it is written as) against
    /// [`MAX_CONTENT_BYTES`]; refuses past that or past the object-count ceiling.
    pub(super) fn push(&mut self, obj: Object) -> Result<ObjRef, SvgImportError> {
        self.charge(weight(&obj))?;
        self.store(obj)
    }

    fn store(&mut self, obj: Object) -> Result<ObjRef, SvgImportError> {
        let num = u32::try_from(self.objects.len().saturating_add(1)).map_err(|_| too_complex())?;
        if self.objects.len() >= MAX_OBJECTS {
            return Err(too_complex());
        }
        self.objects.push(obj);
        Ok(ObjRef { num, generation: 0 })
    }

    /// Add a stream holding `data`, Flate-encoded. The budget is charged the uncompressed length
    /// of `data` less the `charged` bytes of it already counted as they were written, before
    /// anything is compressed: a stream that compresses well costs what it expands to.
    pub(super) fn push_stream(&mut self, dict: Dict, data: &[u8], charged: usize) -> Result<ObjRef, SvgImportError> {
        self.charge(weigh_dict(&dict, 0).saturating_add(data.len().saturating_sub(charged)))?;
        self.store(Object::Stream(Stream::flate(dict, data)))
    }

    /// Count `bytes` of output against [`MAX_CONTENT_BYTES`].
    pub(super) fn charge(&mut self, bytes: usize) -> Result<(), SvgImportError> {
        self.bytes = self.bytes.saturating_add(bytes);
        if self.bytes > MAX_CONTENT_BYTES { Err(too_complex()) } else { Ok(()) }
    }
}

fn too_complex() -> SvgImportError {
    SvgImportError::TooComplex { limit: MAX_CONTENT_BYTES }
}

/// About how many bytes `obj` is written as, never less than a few: what an object costs the
/// budget. A stream counts its stored bytes; [`ObjectTable::push_stream`] charges the unpacked ones.
fn weight(obj: &Object) -> usize {
    weigh(obj, 0)
}

fn weigh(obj: &Object, depth: usize) -> usize {
    if depth > MAX_WEIGHT_DEPTH {
        return 16;
    }
    match obj {
        Object::Name(n) => n.len().saturating_add(2),
        Object::Array(items) => items.iter().fold(8_usize, |sum, o| sum.saturating_add(weigh(o, depth.saturating_add(1))).saturating_add(1)),
        Object::Dict(d) => weigh_dict(d, depth),
        Object::Stream(s) => weigh_dict(&s.dict, depth).saturating_add(s.raw.len()),
        _ => 16,
    }
}

fn weigh_dict(d: &Dict, depth: usize) -> usize {
    d.iter().fold(8_usize, |sum, (k, v)| sum.saturating_add(k.len()).saturating_add(3).saturating_add(weigh(v, depth.saturating_add(1))))
}

/// Which resource category a name lives in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Res {
    ExtGState,
    Pattern,
    XObject,
    Shading,
}

impl Res {
    const fn key(self) -> &'static [u8] {
        match self {
            Self::ExtGState => b"ExtGState",
            Self::Pattern => b"Pattern",
            Self::XObject => b"XObject",
            Self::Shading => b"Shading",
        }
    }

    const fn index(self) -> usize {
        match self {
            Self::ExtGState => 0,
            Self::Pattern => 1,
            Self::XObject => 2,
            Self::Shading => 3,
        }
    }

    const fn prefix(self) -> &'static str {
        match self {
            Self::ExtGState => "G",
            Self::Pattern => "P",
            Self::XObject => "X",
            Self::Shading => "S",
        }
    }
}

/// A content stream under construction with its resource names.
///
/// `base` maps SVG user space of this canvas onto the form's space: the y-flip for page-facing
/// forms, identity inside a tiling pattern. No `cm` is left active at the canvas's top level, so
/// every nested form, pattern matrix and soft mask shares that one space.
#[derive(Debug)]
pub(super) struct Canvas {
    pub(super) out: Vec<u8>,
    pub(super) base: Transform,
    pub(super) bbox: [f64; 4],
    /// How many leading bytes of `out` the budget has been charged for.
    pub(super) charged: usize,
    names: HashMap<(Res, ObjRef), Vec<u8>>,
    /// How many names each category has given out.
    counts: [usize; 4],
    order: Vec<(Res, Vec<u8>, ObjRef)>,
}

impl Canvas {
    /// An empty content stream whose drawing starts from `base`.
    pub(super) fn new(base: Transform, bbox: [f64; 4]) -> Self {
        Self { out: Vec::new(), base, bbox, charged: 0, names: HashMap::new(), counts: [0; 4], order: Vec::new() }
    }

    /// The bytes written since the last call, to charge to the budget.
    pub(super) fn uncharged(&mut self) -> usize {
        let fresh = self.out.len().saturating_sub(self.charged);
        self.charged = self.out.len();
        fresh
    }

    /// A fresh canvas in the same space as `self`.
    pub(super) fn sibling(&self) -> Self {
        Self::new(self.base, self.bbox)
    }

    /// The resource name for `id`, allocating one on first use.
    pub(super) fn name(&mut self, res: Res, id: ObjRef) -> Vec<u8> {
        if let Some(n) = self.names.get(&(res, id)) {
            return n.clone();
        }
        let slot = self.counts.get_mut(res.index());
        let next = slot.as_ref().map_or(1, |c| c.saturating_add(1));
        if let Some(slot) = slot {
            *slot = next;
        }
        let name = format!("{}{next}", res.prefix()).into_bytes();
        self.names.insert((res, id), name.clone());
        self.order.push((res, name.clone(), id));
        name
    }

    /// The `/Resources` dictionary this content needs.
    pub(super) fn resources(&self) -> Dict {
        let mut res = Dict::new();
        for kind in [Res::ExtGState, Res::Pattern, Res::XObject, Res::Shading] {
            let mut sub = Dict::new();
            for (r, name, id) in &self.order {
                if *r == kind {
                    sub.set(name.clone(), Object::Ref(*id));
                }
            }
            if !sub.is_empty() {
                res.set(kind.key().to_vec(), Object::Dict(sub));
            }
        }
        res
    }

    /// Append an operand.
    pub(super) fn num(&mut self, v: f64) {
        write_number(&mut self.out, v);
        self.out.push(b' ');
    }

    /// Append an operator, ending its line.
    pub(super) fn op(&mut self, op: &str) {
        self.out.extend_from_slice(op.as_bytes());
        self.out.push(b'\n');
    }

    /// Append `/name op`.
    pub(super) fn name_op(&mut self, name: &[u8], op: &str) {
        self.out.push(b'/');
        self.out.extend_from_slice(name);
        self.out.push(b' ');
        self.op(op);
    }

    /// Append an operand that is a 32-bit float, in its shortest exact decimal form.
    pub(super) fn num32(&mut self, v: f32) {
        write_number32(&mut self.out, v);
        self.out.push(b' ');
    }

    /// `a b c d e f cm`, every operand at full precision (a scale of 1e-6 stays 0.000001).
    pub(super) fn cm(&mut self, t: Transform) {
        for v in [t.sx, t.ky, t.kx, t.sy, t.tx, t.ty] {
            self.num32(v);
        }
        self.op("cm");
    }

    /// The path-construction operators for `path`, in its own coordinates.
    pub(super) fn path(&mut self, path: &Path) {
        let mut start = Point::zero();
        let mut last = Point::zero();
        for seg in path.segments() {
            match seg {
                PathSegment::MoveTo(p) => {
                    self.point(p);
                    self.op("m");
                    start = p;
                    last = p;
                }
                PathSegment::LineTo(p) => {
                    self.point(p);
                    self.op("l");
                    last = p;
                }
                PathSegment::QuadTo(c, p) => {
                    // Degree elevation: c1 = p0 + 2/3 (c - p0), c2 = p + 2/3 (c - p).
                    let c1 = Point::from_xy(last.x + 2.0 / 3.0 * (c.x - last.x), last.y + 2.0 / 3.0 * (c.y - last.y));
                    let c2 = Point::from_xy(p.x + 2.0 / 3.0 * (c.x - p.x), p.y + 2.0 / 3.0 * (c.y - p.y));
                    self.point(c1);
                    self.point(c2);
                    self.point(p);
                    self.op("c");
                    last = p;
                }
                PathSegment::CubicTo(c1, c2, p) => {
                    self.point(c1);
                    self.point(c2);
                    self.point(p);
                    self.op("c");
                    last = p;
                }
                PathSegment::Close => {
                    self.op("h");
                    last = start;
                }
            }
        }
    }

    fn point(&mut self, p: Point) {
        self.num32(p.x);
        self.num32(p.y);
    }
}

/// A finite number in its shortest exact decimal form, no exponent (Rust never writes one); a
/// non-finite one is written as 0. Nothing is rounded: a drawing in a large viewBox is scaled
/// down by a matrix with tiny entries that rounding would make 0.
fn write_number(out: &mut Vec<u8>, v: f64) {
    write_text(out, v.is_finite().then(|| v.to_string()));
}

fn write_number32(out: &mut Vec<u8>, v: f32) {
    write_text(out, v.is_finite().then(|| v.to_string()));
}

fn write_text(out: &mut Vec<u8>, text: Option<String>) {
    match text {
        Some(t) if t != "-0" => out.extend_from_slice(t.as_bytes()),
        _ => out.push(b'0'),
    }
}

/// An `f32` as the `f64` of its shortest decimal form, so 0.3 stays 0.3.
pub(super) fn widen(v: f32) -> f64 {
    v.to_string().parse().unwrap_or_else(|_| f64::from(v))
}

/// A tiny-skia transform as the six PDF matrix operands `[a b c d e f]`.
pub(super) fn matrix(t: Transform) -> [f64; 6] {
    [t.sx, t.ky, t.kx, t.sy, t.tx, t.ty].map(widen)
}

/// `[a b c d e f]` as a PDF array.
pub(super) fn matrix_obj(t: Transform) -> Object {
    Object::Array(matrix(t).into_iter().map(real).collect())
}

/// A number object: integer when integral, real otherwise.
pub(super) fn real(v: f64) -> Object {
    if !v.is_finite() {
        Object::Int(0)
    } else if v.fract() == 0.0 && v.abs() < 1e15 {
        Object::Int(v as i64)
    } else {
        Object::Real(v)
    }
}

/// A PDF name object.
pub(super) fn name(n: &[u8]) -> Object {
    Object::Name(n.to_vec())
}

/// A PDF array of reals.
pub(super) fn reals(vs: &[f64]) -> Object {
    Object::Array(vs.iter().copied().map(real).collect())
}

/// What kind of transparency group a form is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum GroupKind {
    /// Not a group: a plain form.
    None,
    /// An isolated transparency group (a layer).
    Isolated,
    /// The group of a luminosity soft mask (`/CS /DeviceRGB`).
    Luminosity,
}

/// Close `canvas` into a Form XObject in `table` (ISO 32000-1 §8.10, Table 95).
pub(super) fn finish_form(table: &mut ObjectTable, canvas: Canvas, group: GroupKind) -> Result<ObjRef, SvgImportError> {
    let mut d = Dict::new();
    d.set(b"Type".to_vec(), name(b"XObject"));
    d.set(b"Subtype".to_vec(), name(b"Form"));
    d.set(b"BBox".to_vec(), reals(&canvas.bbox));
    d.set(b"Resources".to_vec(), Object::Dict(canvas.resources()));
    if group != GroupKind::None {
        // §11.6.6 Table 147: /S /Transparency; /I isolates the layer.
        let mut g = Dict::new();
        g.set(b"S".to_vec(), name(b"Transparency"));
        if group == GroupKind::Luminosity {
            g.set(b"CS".to_vec(), name(b"DeviceRGB"));
        } else {
            g.set(b"I".to_vec(), Object::Bool(true));
        }
        d.set(b"Group".to_vec(), Object::Dict(g));
    }
    table.push_stream(d, &canvas.out, canvas.charged)
}
