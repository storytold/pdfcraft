//! A page's filled rectangles and their colours: the bands, boxes and cell backgrounds its content
//! paints, so exports can shade the paragraphs and table cells drawn on them (`w:shd` in Word,
//! ECMA-376 Part 1 §17.3.1.31 and §17.4.33) instead of losing them, which leaves white text on
//! a dark band invisible.

use pdfcraft_content::{Matrix, Op, parse};
use pdfcraft_cos::{DecodeBudget, Dict, Document, ObjRef, Object};

use crate::background::cmyk;
use crate::colour::{Space, set_colour, set_space};
use crate::{EditError, Rgb};

/// How deep `q` may nest (deeper saves are not tracked).
const MAX_SAVES: usize = 64;

/// At most this many fills are returned, and a path keeps at most this many rectangles, so a
/// hostile page stays bounded.
pub const MAX_FILLS: usize = 4096;

/// A filled rectangle thinner than this (points) is a rule, which [`crate::page_rules`] reports.
const THIN: f64 = 2.0;

/// An opaque filled rectangle on the page.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fill {
    /// Its box `[x0, y0, x1, y1]` in default user space (`x0 < x1`, `y0 < y1`).
    pub rect: [f64; 4],
    /// Its colour as sRGB components in 0..=1.
    pub color: Rgb,
}

#[derive(Clone)]
struct State {
    ctm: Matrix,
    space: Space,
    fill: Option<Rgb>,
    /// The fill opacity (`ca`); a fill that isn't opaque is left out, as its colour on the page
    /// depends on what is under it.
    alpha: f64,
    /// The box the forms being read clip what they paint to (their `/BBox`es on the page,
    /// intersected); `None` outside forms.
    clip: Option<[f64; 4]>,
}

/// The page's opaque filled rectangles, in content (painting) order: rectangles (`re`) of paths
/// filled with `f`, `F`, `f*`, `B` or `B*` in a gray, RGB or CMYK colour, upright on the page and
/// more than two points thick both ways (thinner ones are rules), the page's own and those the
/// form XObjects it draws paint (ISO 32000-2 §8.10: a form's content is painted where `Do` draws
/// it, under its `/Matrix` and the graphics state in force), within the walk's limits on forms
/// ([`crate::MAX_FORM_DEPTH`], [`crate::MAX_FORM_VISITS`]). Curved and slanted paths, patterns,
/// shadings and translucent fills are left out. At most [`MAX_FILLS`].
pub fn page_fills(doc: &Document, page: usize) -> Result<Vec<Fill>, EditError> {
    let pages = pdfcraft_model::pages(doc);
    let p = pages.get(page).ok_or(EditError::NoSuchPage(page))?;
    let resources = p.dict.get(b"Resources").map(|r| doc.resolve(r)).and_then(|r| r.as_dict().cloned()).unwrap_or_default();
    let mut decode = DecodeBudget::page();
    let streams = crate::text::content_streams_within(doc, &p.dict, &mut decode)?;
    // Unread content can change the graphics state used by every later stream.
    if streams.iter().any(|stream| stream.read != crate::text::Read::Whole) {
        return Err(EditError::Invalid("page content could not be completely decoded; cannot extract its filled areas safely".into()));
    }
    let pieces = crate::text::joined(&streams);
    let ops = pieces.parse().ops;
    let mut out: Vec<Fill> = Vec::new();
    let mut forms = Forms { path: Vec::new(), budget: crate::text::FormBudget::new(decode) };
    let st = State { ctm: Matrix::IDENTITY, space: Space::Gray, fill: Some([0.0; 3]), alpha: 1.0, clip: None };
    walk(doc, &ops, &resources, st, &mut forms, &mut out);
    out.truncate(MAX_FILLS);
    Ok(out)
}

/// The form XObjects a page's walk is inside, and what it may still spend on them.
struct Forms {
    path: Vec<ObjRef>,
    budget: crate::text::FormBudget,
}

/// The fills `ops` paint, read with `resources` from the graphics state `st`, into `out`; a form
/// they draw is read in turn, as a `q … Q` around its content.
fn walk(doc: &Document, ops: &[Op], resources: &Dict, mut st: State, forms: &mut Forms, out: &mut Vec<Fill>) {
    let (mut held_cs, mut held_gs, none) = (None, None, Dict::new());
    let cs_res = crate::text::resource_dict(doc, resources, b"ColorSpace", &mut held_cs).unwrap_or(&none);
    let gstates = crate::text::resource_dict(doc, resources, b"ExtGState", &mut held_gs).unwrap_or(&none);
    let mut saved: Vec<State> = Vec::new();
    let mut lost_saves = 0usize;
    // The current path's rectangles in page space, the straight-line subpath being drawn (its
    // corners), and whether the path has anything else (a curve, or a subpath that isn't a box).
    let mut rects: Vec<[(f64, f64); 4]> = Vec::new();
    let mut corners: Vec<(f64, f64)> = Vec::new();
    let mut other = false;
    for op in ops {
        if out.len() >= MAX_FILLS {
            break;
        }
        match op.op.as_slice() {
            b"q" => {
                if saved.len() < MAX_SAVES {
                    saved.push(st.clone());
                } else {
                    lost_saves = lost_saves.saturating_add(1);
                }
            }
            b"Q" => {
                if lost_saves > 0 {
                    lost_saves -= 1;
                } else if let Some(s) = saved.pop() {
                    st = s;
                }
            }
            b"cm" => {
                if let Some(m) = Matrix::from_operands(&op.operands) {
                    st.ctm = m.then(&st.ctm);
                }
            }
            b"g" => (st.space, st.fill) = (Space::Gray, op.nums::<1>().map(|[g]| [g; 3])),
            b"rg" => (st.space, st.fill) = (Space::Rgb, op.nums::<3>()),
            b"k" => (st.space, st.fill) = (Space::Cmyk, op.nums::<4>().map(cmyk)),
            // Named spaces (an ICC profile, Indexed, Separation, Lab) through the resources.
            b"cs" => (st.space, st.fill) = set_space(doc, op, cs_res),
            b"sc" | b"scn" => st.fill = set_colour(&st.space, op),
            b"gs" => {
                let mut held = None;
                let gstate = match op.name(0).and_then(|n| gstates.get(n)) {
                    Some(g) => crate::text::dict_in_place(doc, g, &mut held),
                    None => None,
                };
                if let Some(ca) = gstate.and_then(|g| g.get(b"ca")).and_then(|v| doc.resolve(v).as_f64()) {
                    st.alpha = if ca.is_finite() { ca } else { 0.0 };
                }
            }
            b"re" => match op.nums::<4>() {
                Some([x, y, w, h]) => {
                    if rects.len() < MAX_FILLS {
                        rects.push([st.ctm.apply(x, y), st.ctm.apply(x + w, y), st.ctm.apply(x + w, y + h), st.ctm.apply(x, y + h)]);
                    }
                }
                None => other = true,
            },
            // Many writers (LibreOffice among them) draw a box as four lines, `m l l l (l) h`: a
            // subpath of four corners is a rectangle like `re`'s.
            b"m" => {
                other |= close_subpath(&mut corners, &mut rects);
                if let Some([x, y]) = op.nums::<2>() {
                    corners.push(st.ctm.apply(x, y));
                } else {
                    other = true;
                }
            }
            b"l" => match op.nums::<2>() {
                Some([x, y]) if !corners.is_empty() && corners.len() <= 5 => corners.push(st.ctm.apply(x, y)),
                _ => other = true,
            },
            b"h" => other |= close_subpath(&mut corners, &mut rects),
            b"c" | b"v" | b"y" => other = true,
            b"f" | b"F" | b"f*" | b"B" | b"B*" => {
                // Filling closes an open subpath. A path with curves or other shapes besides its
                // rectangles is artwork, not a box.
                other |= close_subpath(&mut corners, &mut rects);
                if !other
                    && st.alpha >= 0.999
                    && let Some(color) = st.fill
                {
                    let color = color.map(|v| if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 });
                    let clipped = |r: [f64; 4]| match st.clip {
                        Some(c) => thick([r[0].max(c[0]), r[1].max(c[1]), r[2].min(c[2]), r[3].min(c[3])]),
                        None => Some(r),
                    };
                    out.extend(rects.iter().filter_map(upright_box).filter_map(clipped).map(|rect| Fill { rect, color }));
                }
                (rects, other) = (Vec::new(), false);
            }
            b"S" | b"s" | b"b" | b"b*" | b"n" => (rects, corners, other) = (Vec::new(), Vec::new(), false),
            b"Do" => {
                let Some(name) = op.name(0) else { continue };
                if let Some(form) = crate::text::form_call(doc, resources, name, st.ctm, &forms.path, &mut forms.budget) {
                    if let Some(r) = form.obj {
                        forms.path.push(r);
                    }
                    // A form paints only inside its `/BBox` (ISO 32000-2 §8.10.1), on the page
                    // under its matrix; a box that is missing or not four numbers clips nothing.
                    let bbox = form_bbox(doc, resources, name).map(|b| form.ctm.bbox(b));
                    let clip = match (st.clip, bbox) {
                        (Some(c), Some(b)) => Some([c[0].max(b[0]), c[1].max(b[1]), c[2].min(b[2]), c[3].min(b[3])]),
                        (c, b) => c.or(b),
                    };
                    let inner = State { ctm: form.ctm, clip, ..st.clone() };
                    walk(doc, &parse(&form.data).ops, form.resources(resources), inner, forms, out);
                    if form.obj.is_some() {
                        forms.path.pop();
                    }
                }
            }
            _ => {}
        }
    }
}

/// Ends the straight-line subpath in `corners`: four corners (a fifth back on the first is the
/// same box) go to `rects` as a rectangle. Returns whether it was something else, which makes the
/// path artwork. An empty subpath is nothing.
fn close_subpath(corners: &mut Vec<(f64, f64)>, rects: &mut Vec<[(f64, f64); 4]>) -> bool {
    let mut c = std::mem::take(corners);
    if c.is_empty() {
        return false;
    }
    let same = |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).abs() <= 0.01 && (a.1 - b.1).abs() <= 0.01;
    if c.len() == 5 && c.first().zip(c.last()).is_some_and(|(a, b)| same(*a, *b)) {
        c.pop();
    }
    match c.as_slice() {
        [a, b, cc, d] if rects.len() < MAX_FILLS => {
            rects.push([*a, *b, *cc, *d]);
            false
        }
        _ => true,
    }
}

/// The `/BBox` of the form XObject `name` in `resources`, in its own space (normalised), when it
/// is four finite numbers.
fn form_bbox(doc: &Document, resources: &Dict, name: &[u8]) -> Option<[f64; 4]> {
    let mut held = None;
    let form = doc.resolve(crate::text::resource_dict(doc, resources, b"XObject", &mut held)?.get(name)?);
    let Object::Stream(s) = &*form else { return None };
    let b = doc.resolve(s.dict.get(b"BBox")?);
    let v: Vec<f64> = b.as_array()?.iter().map(|x| doc.resolve(x).as_f64().filter(|v| v.is_finite())).collect::<Option<_>>()?;
    let [x0, y0, x1, y1] = <[f64; 4]>::try_from(v).ok()?;
    Some([x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)])
}

/// `r` when it is more than [`THIN`] thick both ways.
fn thick(r: [f64; 4]) -> Option<[f64; 4]> {
    (r[2] - r[0] > THIN && r[3] - r[1] > THIN).then_some(r)
}

/// The box of an upright rectangle more than [`THIN`] thick both ways, or `None` for a slanted,
/// thin or non-finite one.
fn upright_box(q: &[(f64, f64); 4]) -> Option<[f64; 4]> {
    let upright = |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).abs() <= 0.01 || (a.1 - b.1).abs() <= 0.01;
    if !(upright(q[0], q[1]) && upright(q[1], q[2]) && upright(q[2], q[3]) && upright(q[3], q[0])) {
        return None;
    }
    let xs = q.map(|p| p.0);
    let ys = q.map(|p| p.1);
    let r = [
        xs.iter().copied().fold(f64::INFINITY, f64::min),
        ys.iter().copied().fold(f64::INFINITY, f64::min),
        xs.iter().copied().fold(f64::NEG_INFINITY, f64::max),
        ys.iter().copied().fold(f64::NEG_INFINITY, f64::max),
    ];
    (r.iter().all(|v| v.is_finite()) && r[2] - r[0] > THIN && r[3] - r[1] > THIN).then_some(r)
}
