//! A measurement's geometry as the shared dimension-record layout stores it.
use super::{MAX_LISTED_WORK, MAX_POINTS};
use crate::{Kind, Point, angle, circle, claimed_kind};
use pdfcraft_cos::{Dict, Document, ObjRef, Object};

/// Circle fits charged while one edit reads new measurements' geometry, against [`MAX_LISTED_WORK`].
pub(super) struct Fitting {
    fits: circle::Fits,
    work: usize,
}

impl Fitting {
    pub(super) fn new() -> Self {
        Self { fits: circle::Fits::new(), work: 0 }
    }
    pub(super) fn spent(&self) -> bool {
        self.work > MAX_LISTED_WORK
    }
}

/// The kind and geometry of a measurement new to the record, from its annotation, in the same
/// default user space: a line's `/L` ends as `/A` and `/B`; a path's `/Vertices` as `/Points`,
/// closed and an area for a polygon; a radius or diameter as its fitted circle; an angle as its
/// apex, arm directions and arc radius. A radius or diameter whose line was moved off its circle
/// is a line. `None` when the annotation has no readable geometry, or the fit would pass the bound.
pub(super) fn geometry(doc: &Document, r: ObjRef, fitting: &mut Fitting) -> Option<Dict> {
    let annot = doc.get(r);
    let a = annot.as_dict()?;
    let kind = claimed_kind(doc, a)?;
    let numbers = |key: &[u8]| -> Vec<f64> {
        let v = a.get(key).map(|v| doc.resolve(v));
        // A path past the point limit has no shape here: a truncated one would be stored as if whole.
        let list = v.as_deref().and_then(Object::as_array).filter(|xs| xs.len() <= MAX_POINTS.saturating_mul(2));
        let list = list.map(|xs| xs.iter().map(|x| doc.resolve(x).as_f64()).collect());
        list.and_then(|xs: Option<Vec<f64>>| xs).filter(|xs| xs.iter().all(|x| x.is_finite())).unwrap_or_default()
    };
    let fitted = if circle::is_circular(kind) {
        let c = circle::saved_circle(doc, a, &mut fitting.fits, &mut fitting.work, MAX_LISTED_WORK);
        if fitting.spent() {
            return None;
        }
        c
    } else {
        None
    };
    match (kind, fitted) {
        (_, Some((kind, c))) => Some(circular(kind, &c)),
        (Kind::Angle, _) => angular(&numbers(b"Vertices")),
        (Kind::Distance | Kind::Radius | Kind::Diameter, None) => linear(&numbers(b"L")),
        (Kind::Perimeter | Kind::Area, None) => {
            let subtype = a.get(b"Subtype").map(|s| doc.resolve(s));
            perimeter(numbers(b"Vertices"), subtype.as_deref().and_then(Object::as_name) == Some(&b"Polygon"[..]))
        }
    }
}

/// Every key the builders below write besides `/Kind`.
const SHAPE_KEYS: [&[u8]; 14] = [
    b"A",
    b"B",
    b"Constraint",
    b"Points",
    b"Closed",
    b"Area",
    b"Center",
    b"Radius",
    b"Residual",
    b"Diameter",
    b"Apex",
    b"DirA",
    b"DirB",
    b"ArcRadius",
];

/// Whether a stored entry already holds any part of a shape.
pub(super) fn has_shape(d: &Dict) -> bool {
    SHAPE_KEYS.iter().any(|k| d.get(k).is_some())
}

fn pair(p: Point) -> Object {
    Object::Array(vec![Object::Real(p[0]), Object::Real(p[1])])
}

fn linear(l: &[f64]) -> Option<Dict> {
    let [x1, y1, x2, y2, ..] = l else { return None };
    let mut d = Dict::new();
    d.set(b"Kind".to_vec(), Object::name("linear"));
    d.set(b"A".to_vec(), pair([*x1, *y1]));
    d.set(b"B".to_vec(), pair([*x2, *y2]));
    d.set(b"Constraint".to_vec(), Object::name("aligned"));
    Some(d)
}

fn perimeter(v: Vec<f64>, closed: bool) -> Option<Dict> {
    if v.len() < 4 || !v.len().is_multiple_of(2) {
        return None;
    }
    let mut d = Dict::new();
    d.set(b"Kind".to_vec(), Object::name("perimeter"));
    d.set(b"Points".to_vec(), Object::Array(v.into_iter().map(Object::Real).collect()));
    d.set(b"Closed".to_vec(), Object::Bool(closed));
    if closed {
        d.set(b"Area".to_vec(), Object::Bool(true));
    }
    Some(d)
}

fn circular(kind: Kind, c: &circle::Circle) -> Dict {
    let mut d = Dict::new();
    d.set(b"Kind".to_vec(), Object::name("circular"));
    d.set(b"Center".to_vec(), pair(c.center));
    d.set(b"Radius".to_vec(), Object::Real(c.radius));
    d.set(b"Residual".to_vec(), Object::Real(c.residual));
    d.set(b"Diameter".to_vec(), Object::Bool(kind == Kind::Diameter));
    d
}

/// An angle's `[arm a, apex, arm b, arc point, ..]` vertices as the apex, the arms' unit
/// directions from it, and the arc radius.
fn angular(v: &[f64]) -> Option<Dict> {
    let points: Vec<Point> = v.as_chunks::<2>().0.iter().take(4).copied().collect();
    let (apex, dir_a, dir_b) = angle::arms(&points).ok()?;
    let radius = angle::radius(&points).ok()?;
    let mut d = Dict::new();
    d.set(b"Kind".to_vec(), Object::name("angular"));
    d.set(b"Apex".to_vec(), pair(apex));
    d.set(b"DirA".to_vec(), pair(dir_a));
    d.set(b"DirB".to_vec(), pair(dir_b));
    d.set(b"ArcRadius".to_vec(), Object::Real(radius));
    Some(d)
}
