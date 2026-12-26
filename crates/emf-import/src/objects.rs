// Copyright (c) 2026 Ken Mantle (KenM76). MIT; adapted from pdfcer's emf_import/mod.rs and svg_import/objects.rs.
//! The importer's local object table and the content writer.

use std::collections::HashMap;

use kurbo::{BezPath, PathEl, Point};
use pdfcraft_cos::{Dict, ObjRef, Object, Stream};

use crate::{EmfImportError, MAX_CONTENT_BYTES};

/// Most objects one import may create.
pub(crate) const MAX_OBJECTS: usize = 200_000;

/// The local object table plus the running output budget. Objects are numbered `index + 1` and
/// renumbered into a document at the end (see `ImportedEmf::add_to`).
#[derive(Debug, Default)]
pub(crate) struct ObjectTable {
    pub(crate) objects: Vec<Object>,
    bytes: usize,
}

impl ObjectTable {
    /// Add `obj`, charging its size against [`MAX_CONTENT_BYTES`]; refuses past that
    /// ([`EmfImportError::TooComplex`]) or past the object-count ceiling ([`EmfImportError::TooManyObjects`]).
    pub(crate) fn push(&mut self, obj: Object) -> Result<ObjRef, EmfImportError> {
        let size = match &obj {
            Object::Stream(s) => s.raw.len().saturating_add(64),
            _ => 64,
        };
        self.charge(size)?;
        let too_many = || EmfImportError::TooManyObjects { limit: MAX_OBJECTS };
        let num = u32::try_from(self.objects.len().saturating_add(1)).map_err(|_| too_many())?;
        if self.objects.len() >= MAX_OBJECTS {
            return Err(too_many());
        }
        self.objects.push(obj);
        Ok(ObjRef { num, generation: 0 })
    }

    /// Add a stream holding `data`, Flate-encoded.
    pub(crate) fn push_stream(&mut self, dict: Dict, data: &[u8]) -> Result<ObjRef, EmfImportError> {
        self.push(Object::Stream(Stream::flate(dict, data)))
    }

    /// Count `bytes` of output against [`MAX_CONTENT_BYTES`].
    pub(crate) fn charge(&mut self, bytes: usize) -> Result<(), EmfImportError> {
        self.bytes = self.bytes.saturating_add(bytes);
        if self.bytes > MAX_CONTENT_BYTES { Err(too_complex()) } else { Ok(()) }
    }

    /// Bytes charged so far.
    pub(crate) const fn used(&self) -> usize {
        self.bytes
    }
}

pub(crate) fn too_complex() -> EmfImportError {
    EmfImportError::TooComplex { limit: MAX_CONTENT_BYTES }
}

/// Which resource category a name lives in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Res {
    ExtGState,
    Pattern,
    XObject,
    Font,
}

impl Res {
    const fn key(self) -> &'static [u8] {
        match self {
            Self::ExtGState => b"ExtGState",
            Self::Pattern => b"Pattern",
            Self::XObject => b"XObject",
            Self::Font => b"Font",
        }
    }

    const fn prefix(self) -> &'static str {
        match self {
            Self::ExtGState => "G",
            Self::Pattern => "P",
            Self::XObject => "X",
            Self::Font => "F",
        }
    }
}

/// A content stream under construction with its resource names.
#[derive(Debug, Default)]
pub(crate) struct Canvas {
    pub(crate) out: Vec<u8>,
    names: HashMap<(Res, ObjRef), Vec<u8>>,
    order: Vec<(Res, Vec<u8>, ObjRef)>,
    counts: HashMap<Res, usize>,
}

impl Canvas {
    /// The resource name for `id`, allocating one on first use.
    pub(crate) fn name(&mut self, res: Res, id: ObjRef) -> Vec<u8> {
        if let Some(n) = self.names.get(&(res, id)) {
            return n.clone();
        }
        let count = self.counts.entry(res).or_insert(0);
        *count = count.saturating_add(1);
        let name = format!("{}{}", res.prefix(), count).into_bytes();
        self.names.insert((res, id), name.clone());
        self.order.push((res, name.clone(), id));
        name
    }

    /// The `/Resources` dictionary this content needs.
    pub(crate) fn resources(&self) -> Dict {
        let mut res = Dict::new();
        for kind in [Res::ExtGState, Res::Pattern, Res::XObject, Res::Font] {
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
    pub(crate) fn num(&mut self, v: f64) {
        write_number(&mut self.out, v);
        self.out.push(b' ');
    }

    /// Append a matrix scale or rotation coefficient, keeping six significant digits however
    /// small it is.
    pub(crate) fn scale_num(&mut self, v: f64) {
        write_scale(&mut self.out, v);
        self.out.push(b' ');
    }

    /// Append an operator, ending its line.
    pub(crate) fn op(&mut self, op: &str) {
        self.out.extend_from_slice(op.as_bytes());
        self.out.push(b'\n');
    }

    /// Append `/name op`.
    pub(crate) fn name_op(&mut self, name: &[u8], op: &str) {
        self.out.push(b'/');
        self.out.extend_from_slice(name);
        self.out.push(b' ');
        self.op(op);
    }

    /// `a b c d e f cm`.
    pub(crate) fn cm(&mut self, m: [f64; 6]) {
        for v in &m[..4] {
            self.scale_num(*v);
        }
        for v in &m[4..] {
            self.num(*v);
        }
        self.op("cm");
    }

    /// `r g b rg` (fill) or `r g b RG` (stroke) for an RGBA colour; alpha is not written here.
    pub(crate) fn colour(&mut self, c: [u8; 4], stroke: bool) {
        for v in &c[..3] {
            self.num(f64::from(*v) / 255.0);
        }
        self.op(if stroke { "RG" } else { "rg" });
    }

    /// The path-construction operators for `path`, in its own coordinates.
    pub(crate) fn path(&mut self, path: &BezPath) {
        let mut start = Point::ORIGIN;
        let mut last = Point::ORIGIN;
        for el in path.elements() {
            match *el {
                PathEl::MoveTo(p) => {
                    self.point(p);
                    self.op("m");
                    start = p;
                    last = p;
                }
                PathEl::LineTo(p) => {
                    self.point(p);
                    self.op("l");
                    last = p;
                }
                PathEl::QuadTo(c, p) => {
                    // Degree elevation: c1 = p0 + 2/3 (c - p0), c2 = p + 2/3 (c - p).
                    self.point(last.lerp(c, 2.0 / 3.0));
                    self.point(p.lerp(c, 2.0 / 3.0));
                    self.point(p);
                    self.op("c");
                    last = p;
                }
                PathEl::CurveTo(c1, c2, p) => {
                    self.point(c1);
                    self.point(c2);
                    self.point(p);
                    self.op("c");
                    last = p;
                }
                PathEl::ClosePath => {
                    self.op("h");
                    last = start;
                }
            }
        }
    }

    fn point(&mut self, p: Point) {
        self.num(p.x);
        self.num(p.y);
    }
}

/// A finite number in at most five decimals, no exponent; a non-finite one is written as 0.
pub(crate) fn write_number(out: &mut Vec<u8>, v: f64) {
    if !v.is_finite() || v.abs() >= 1e15 {
        out.push(b'0');
        return;
    }
    let text = format!("{v:.5}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    out.extend_from_slice(if text.is_empty() || text == "-0" { "0" } else { text }.as_bytes());
}

/// A finite number with six significant digits, no exponent; a non-finite one is written as 0.
pub(crate) fn write_scale(out: &mut Vec<u8>, v: f64) {
    if !v.is_finite() || v.abs() >= 1e15 || v == 0.0 {
        out.push(b'0');
        return;
    }
    let decimals = (5.0 - v.abs().log10().floor()).clamp(5.0, 40.0) as usize;
    let text = format!("{v:.decimals$}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    out.extend_from_slice(if text.is_empty() || text == "-0" { "0" } else { text }.as_bytes());
}

/// A number object: integer when integral, real otherwise.
pub(crate) fn real(v: f64) -> Object {
    if !v.is_finite() {
        Object::Int(0)
    } else if v.fract() == 0.0 && v.abs() < 1e15 {
        Object::Int(v as i64)
    } else {
        Object::Real(v)
    }
}

/// A PDF name object.
pub(crate) fn name(n: &[u8]) -> Object {
    Object::Name(n.to_vec())
}

/// A PDF array of numbers.
pub(crate) fn reals(vs: &[f64]) -> Object {
    Object::Array(vs.iter().copied().map(real).collect())
}
