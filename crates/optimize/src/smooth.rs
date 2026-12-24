// Portions adapted from pdfcer (https://github.com/KenM76/pdfcer).
// Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.
//! Fit curves to line runs: a run of straight `l` segments tracing a curve, as CAD
//! exporters write arcs and splines, becomes fitted cubic `c` segments (ISO 32000-2 §8.5.2.2,
//! Table 58), or one `l` where it is straight, within a tolerance measured on the page.
//!
//! Kept exactly: every run's end points, every corner of 30° or more, every dashed path (moving
//! a vertex moves the dashes), and every byte outside the replaced runs. A run is rewritten only
//! when the rewrite is shorter. Only page content is read; form XObjects are left as they are.
//! The tolerances are this crate's own: the fit gets 90% of the tolerance, control points are
//! rounded so that rounding moves them at most a twentieth of it, and each curve is measured
//! again after rounding.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use pdfcraft_content::{Matrix, Op, parse};
use pdfcraft_cos::{DecodeBudget, Dict, Document, ObjRef, Object, Stream, serialize};

use crate::images::{content_bytes, page_resources};
use crate::smooth_fit::{self, MAX_COORD, Piece, Pt, Work};
use crate::{OptimizeError, Report, Stage};

/// Segments a run needs before fitting is worth trying.
const MIN_SEGMENTS: usize = 4;
/// Vertices fitted at once; a longer run is fitted in pieces of this size.
const MAX_RUN: usize = 4096;
/// Runs held while their path is still being built.
const MAX_PENDING_RUNS: usize = 4096;
/// The cosine of 30°: a sharper turn is a corner and stays one.
const CORNER_COS: f64 = 0.866_025_403_784_438_6;
/// Graphics-state nesting tracked; a deeper `q` stops the scan.
const MAX_NESTING: usize = 4096;
/// Distance tests one page may spend on fitting (a few seconds at most).
const DOC_WORK: u64 = 200_000_000;
/// The tolerance range, in points; a value outside is clamped.
pub const MIN_TOLERANCE: f64 = 0.001;
pub const MAX_TOLERANCE: f64 = 10.0;

/// A run of consecutive `l` operators in one subpath.
struct Run {
    /// From the first `l`'s first operand to the end of the last `l`.
    start: usize,
    end: usize,
    /// The current point before the run, then each `l`'s point, in user space.
    points: Vec<Pt>,
    /// The operands of each `l`, as written, for the points after the first.
    written: Vec<[Object; 2]>,
    ctm: Matrix,
}

/// What smoothing one page's content did.
#[derive(Debug, Default)]
pub(crate) struct Smoothed {
    /// `(start, end, bytes)` replacements, in order, none overlapping.
    pub edits: Vec<(usize, usize, Vec<u8>)>,
    pub segments: usize,
    pub curves: usize,
    pub lines: usize,
    pub saved: usize,
}

/// Graphics state the scan follows: the CTM, and whether the line is dashed.
#[derive(Clone, Copy)]
struct Gs {
    ctm: Matrix,
    dashed: bool,
}

/// Every operand as a finite number, or `None`.
fn numbers(op: &Op) -> Option<Vec<f64>> {
    op.operands.iter().map(|o| o.as_f64().filter(|v| v.is_finite())).collect()
}

fn last_point(n: &[f64]) -> Option<Pt> {
    match n {
        [.., x, y] => Some(Pt::new(*x, *y)),
        _ => None,
    }
}

/// The dash a `d` operator sets: any non-empty array dashes; anything else is taken as dashed.
fn dash_operand(op: &Op) -> bool {
    match op.operands.first() {
        Some(Object::Array(a)) => !a.is_empty(),
        _ => true,
    }
}

/// Every run of more than `MIN_SEGMENTS` segments drawn undashed under an invertible CTM.
/// `ext_dash` answers whether the ExtGState named by a `gs` sets a dash, when it sets one.
fn runs(ops: &[Op], base: Matrix, ext_dash: &dyn Fn(&[u8]) -> Option<bool>) -> Vec<Run> {
    let mut out = Vec::new();
    let mut gs = Gs { ctm: base, dashed: false };
    let mut stack: Vec<Gs> = Vec::new();
    let (mut current, mut subpath): (Option<Pt>, Option<Pt>) = (None, None);
    let mut run: Option<Run> = None;
    // Runs wait for the operator that paints them: the dash in force there is the one that counts.
    let mut pending: Vec<Run> = Vec::new();
    let keep = |r: Run, pending: &mut Vec<Run>| {
        if r.points.len() > MIN_SEGMENTS + 1 && r.ctm.invert().is_some() && pending.len() < MAX_PENDING_RUNS {
            pending.push(r);
        }
    };
    for op in ops {
        let nums = numbers(op);
        if op.is("l")
            && let Some([x, y]) = nums.as_deref()
            && let [ox, oy] = op.operands.as_slice()
        {
            let p = Pt::new(*x, *y);
            if run.is_none()
                && let Some(c) = current
            {
                run = Some(Run { start: op.span.start, end: op.span.end, points: vec![c], written: Vec::new(), ctm: gs.ctm });
            }
            if let Some(r) = &mut run {
                r.points.push(p);
                r.written.push([ox.clone(), oy.clone()]);
                r.end = op.span.end;
            }
            current = Some(p);
            continue;
        }
        if let Some(r) = run.take() {
            keep(r, &mut pending);
        }
        if is_paint(op) {
            if !gs.dashed {
                out.append(&mut pending);
            }
            pending.clear();
        }
        let nums = nums.unwrap_or_default();
        current = match op.op.as_slice() {
            b"m" => {
                subpath = last_point(&nums);
                subpath
            }
            b"c" | b"v" | b"y" => last_point(&nums),
            b"re" => {
                subpath = match nums.as_slice() {
                    [x, y, _, _] => Some(Pt::new(*x, *y)),
                    _ => None,
                };
                subpath
            }
            b"h" => current.and(subpath),
            _ => None,
        };
        match op.op.as_slice() {
            b"q" if stack.len() < MAX_NESTING => stack.push(gs),
            b"q" => break,
            b"Q" => gs = stack.pop().unwrap_or(gs),
            b"cm" => {
                // The renderer takes the last six operands; a matrix that cannot be read leaves the
                // CTM unknown, so the scan stops.
                let [.., a, b, c, d, e, f] = nums.as_slice() else { break };
                gs.ctm = Matrix([*a, *b, *c, *d, *e, *f]).then(&gs.ctm);
            }
            b"d" => gs.dashed = dash_operand(op),
            b"gs" => {
                if let Some(dashed) = op.last_name().and_then(ext_dash) {
                    gs.dashed = dashed;
                }
            }
            _ => {}
        }
    }
    out
}

/// Whether `op` ends the current path.
fn is_paint(op: &Op) -> bool {
    matches!(op.op.as_slice(), b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" | b"n")
}

/// The smoothing of the operators `ops` read from `data`, at `tol` points; `base` takes user space
/// to points.
pub(crate) fn smooth_ops(data: &[u8], ops: &[Op], base: Matrix, tol: f64, work: &Work, ext_dash: &dyn Fn(&[u8]) -> Option<bool>) -> Smoothed {
    let mut out = Smoothed::default();
    if !(tol.is_finite() && tol > 0.0) {
        return out;
    }
    let tol = tol.clamp(MIN_TOLERANCE, MAX_TOLERANCE);
    for run in runs(ops, base, ext_dash) {
        let Some(original) = data.get(run.start..run.end) else { continue };
        let Some(r) = rewrite(&run, tol, work) else { continue };
        // Writing the same lines again with their numbers reformatted is no smoothing.
        let simplified = r.curves > 0 || r.lines + 1 < run.points.len();
        if simplified && r.bytes.len() < original.len() {
            out.segments += run.points.len() - 1;
            out.curves += r.curves;
            out.lines += r.lines;
            out.saved += original.len() - r.bytes.len();
            out.edits.push((run.start, run.end, r.bytes));
        }
    }
    out
}

struct Rewrite {
    bytes: Vec<u8>,
    curves: usize,
    lines: usize,
}

/// The run's replacement: fitted on the page, written in user space with the original end
/// points, each curve measured again after rounding.
fn rewrite(run: &Run, tol: f64, work: &Work) -> Option<Rewrite> {
    let inverse = run.ctm.invert()?;
    let page: Vec<Pt> = run
        .points
        .iter()
        .map(|p| {
            let (x, y) = run.ctm.apply(p.x, p.y);
            Pt::new(x, y)
        })
        .collect();
    if !page.iter().all(|p| p.x.is_finite() && p.y.is_finite() && p.x.abs() <= MAX_COORD && p.y.abs() <= MAX_COORD) {
        return None;
    }
    // Vertices that coincide on the page are one vertex for the fit.
    let mut kept: Vec<usize> = vec![0];
    for (i, p) in page.iter().enumerate().skip(1) {
        if p.distance(*page.get(*kept.last()?)?) > 1e-9 {
            kept.push(i);
        }
    }
    let pts: Vec<Pt> = kept.iter().filter_map(|&i| page.get(i).copied()).collect();
    if pts.len() < 2 {
        return None;
    }
    let mut e = Emitter {
        run,
        kept: &kept,
        pts: &pts,
        inverse,
        decimals: decimals(run.ctm, tol),
        tol,
        work,
        out: Rewrite { bytes: Vec::new(), curves: 0, lines: 0 },
    };
    let mut from = 0;
    while from + 1 < pts.len() {
        let to = (from + MAX_RUN).min(pts.len() - 1);
        let mut start = from;
        for piece in smooth_fit::fit(pts.get(from..=to)?, tol * 0.9, CORNER_COS, work) {
            let end = piece.end() + from;
            match piece {
                Piece::Line { .. } => e.line(end),
                Piece::Curve { c1, c2, .. } => e.curve(start, end, c1, c2),
            }
            start = end;
        }
        from = to;
    }
    Some(e.out)
}

/// Decimal places for a control point, so that rounding moves it on the page by at most a
/// twentieth of `tol`: a half unit in the last place in each user-space coordinate, stretched by
/// at most the Frobenius norm of the CTM's linear part.
fn decimals(ctm: Matrix, tol: f64) -> usize {
    let [a, b, c, d, ..] = ctm.0;
    let stretch = (a * a + b * b + c * c + d * d).sqrt();
    let places = (14.2 * stretch / tol).log10().ceil();
    if places.is_finite() { places.clamp(0.0, 6.0) as usize } else { 6 }
}

fn write_number(out: &mut Vec<u8>, v: f64, decimals: usize) {
    let s = format!("{v:.decimals$}");
    let s = if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.') } else { s.as_str() };
    out.extend_from_slice(if s == "-0" { b"0" } else { s.as_bytes() });
}

struct Emitter<'a> {
    run: &'a Run,
    /// For each fitted vertex, its index in `run.points`.
    kept: &'a [usize],
    /// The fitted vertices, on the page.
    pts: &'a [Pt],
    inverse: Matrix,
    decimals: usize,
    tol: f64,
    work: &'a Work,
    out: Rewrite,
}

impl Emitter<'_> {
    fn newline(&mut self) {
        if !self.out.bytes.is_empty() {
            self.out.bytes.push(b'\n');
        }
    }

    /// An `l` to fitted vertex `i`, with the operands as written.
    fn line_to(&mut self, i: usize) {
        let written = self.kept.get(i).and_then(|&k| k.checked_sub(1)).and_then(|k| self.run.written.get(k));
        let Some([x, y]) = written else { return };
        self.newline();
        serialize(x, &mut self.out.bytes);
        self.out.bytes.push(b' ');
        serialize(y, &mut self.out.bytes);
        self.out.bytes.extend_from_slice(b" l");
        self.out.lines += 1;
    }

    fn line(&mut self, end: usize) {
        self.line_to(end);
    }

    fn round(&self, page: Pt) -> Pt {
        let (x, y) = self.inverse.apply(page.x, page.y);
        let scale = 10f64.powi(self.decimals as i32);
        Pt::new((x * scale).round() / scale, (y * scale).round() / scale)
    }

    /// The curve, measured again with its rounded control points; past the tolerance the
    /// original lines stay.
    fn curve(&mut self, start: usize, end: usize, c1: Pt, c2: Pt) {
        let (u1, u2) = (self.round(c1), self.round(c2));
        let map = |p: Pt| {
            let (x, y) = self.run.ctm.apply(p.x, p.y);
            Pt::new(x, y)
        };
        let ends = self.pts.get(start).zip(self.pts.get(end));
        let stretch = self.pts.get(start..=end);
        let within =
            ends.zip(stretch).and_then(|((&a, &b), s)| smooth_fit::deviation(s, [a, map(u1), map(u2), b], self.work)).is_some_and(|d| d <= self.tol);
        let finite = [u1, u2].iter().all(|p| p.x.is_finite() && p.y.is_finite());
        if !(within && finite) {
            (start + 1..=end).for_each(|i| self.line_to(i));
            return;
        }
        self.newline();
        for v in [u1.x, u1.y, u2.x, u2.y] {
            write_number(&mut self.out.bytes, v, self.decimals);
            self.out.bytes.push(b' ');
        }
        let written = self.kept.get(end).and_then(|&k| k.checked_sub(1)).and_then(|k| self.run.written.get(k));
        let Some([x, y]) = written else { return };
        serialize(x, &mut self.out.bytes);
        self.out.bytes.push(b' ');
        serialize(y, &mut self.out.bytes);
        self.out.bytes.extend_from_slice(b" c");
        self.out.curves += 1;
    }
}

/// Whether the ExtGState `name` of `resources` sets a dash (Table 57 `/D`), when it sets one.
fn ext_gstate_dash(doc: &Document, resources: &Dict, name: &[u8]) -> Option<bool> {
    let states = doc.resolve(resources.get(b"ExtGState")?).as_dict().cloned()?;
    let state = doc.resolve(states.get(name)?).as_dict().cloned()?;
    let dash = doc.resolve(state.get(b"D")?).as_array().cloned()?;
    let pattern = doc.resolve(dash.first()?).as_array().cloned()?;
    Some(!pattern.is_empty())
}

/// The objects a page's `/Contents` names: the entry itself and each stream of an array.
fn content_refs(doc: &Document, contents: &Object) -> HashSet<ObjRef> {
    let mut out = HashSet::new();
    if let Object::Ref(r) = contents {
        out.insert(*r);
    }
    if let Some(parts) = doc.resolve(contents).as_array() {
        out.extend(parts.iter().filter_map(Object::as_ref));
    }
    out
}

/// Smooth one page; returns what it did, `None` when the page is left alone.
fn smooth_page(doc: &mut Document, page: ObjRef, tol: f64, work: &Work, shared: &HashSet<ObjRef>, report: &mut Report) -> Result<(), OptimizeError> {
    let Some(contents) = doc.get(page).as_dict().and_then(|d| d.get(b"Contents").cloned()) else { return Ok(()) };
    // A private copy of content other pages use would be larger than the original it replaces.
    if content_refs(doc, &contents).iter().any(|r| shared.contains(r)) {
        return Ok(());
    }
    // A page whose content isn't all known is left alone: rewriting it would drop the rest.
    let Some(data) = content_bytes(doc, &contents, &mut DecodeBudget::page()) else { return Ok(()) };
    // A run needs at least this many line operators, and most pages have none.
    if data.iter().filter(|&&b| b == b'l').count() <= MIN_SEGMENTS {
        return Ok(());
    }
    let parsed = parse(&data);
    if parsed.skipped > 0 || parsed.ambiguous_images > 0 {
        return Ok(());
    }
    let resources = page_resources(doc, page).unwrap_or_default();
    // One lookup per graphics-state name: a hostile page repeats `gs` thousands of times.
    let seen: RefCell<HashMap<Vec<u8>, Option<bool>>> = RefCell::new(HashMap::new());
    let dash_of = |name: &[u8]| -> Option<bool> {
        if let Some(known) = seen.borrow().get(name) {
            return *known;
        }
        let found = ext_gstate_dash(doc, &resources, name);
        seen.borrow_mut().insert(name.to_vec(), found);
        found
    };
    let unit = doc.get(page).as_dict().map_or(1.0, |d| pdfcraft_model::Page { obj: page, dict: d.clone() }.user_unit(doc));
    let s = smooth_ops(&data, &parsed.ops, Matrix([unit, 0.0, 0.0, unit, 0.0, 0.0]), tol, work, &dash_of);
    if s.edits.is_empty() {
        return Ok(());
    }
    let mut out = Vec::with_capacity(data.len().saturating_sub(s.saved));
    let mut at = 0;
    for (start, end, bytes) in &s.edits {
        out.extend_from_slice(data.get(at..*start).unwrap_or_default());
        out.extend_from_slice(bytes);
        at = *end;
    }
    out.extend_from_slice(data.get(at..).unwrap_or_default());
    let stream = doc.add(Object::Stream(Stream::flate(Dict::new(), &out)));
    doc.update_dict(page, |p| p.set(b"Contents".to_vec(), Object::Ref(stream)))?;
    report.smoothed_pages += 1;
    report.smoothed_segments += s.segments;
    report.smoothed_curves += s.curves;
    report.smoothed_lines += s.lines;
    report.smoothed_bytes_saved += s.saved;
    Ok(())
}

/// The content objects that more than one of `pages` names.
fn shared_contents(doc: &Document, pages: &[ObjRef]) -> HashSet<ObjRef> {
    let mut seen = HashSet::new();
    let mut shared = HashSet::new();
    for p in pages {
        let contents = doc.get(*p).as_dict().and_then(|d| d.get(b"Contents").cloned()).unwrap_or(Object::Null);
        shared.extend(content_refs(doc, &contents).into_iter().filter(|r| !seen.insert(*r)));
    }
    shared
}

/// Smooth the line runs of every page in `pages` to within `tol` points.
pub(crate) fn run(
    doc: &mut Document,
    pages: &[ObjRef],
    tol: f64,
    report: &mut Report,
    progress: &mut dyn FnMut(Stage) -> bool,
) -> Result<(), OptimizeError> {
    if !(tol.is_finite() && tol > 0.0) {
        return Ok(());
    }
    // One allowance for the whole document, so many hostile pages cost no more than one.
    let work = Work::new(DOC_WORK);
    let shared = shared_contents(doc, pages);
    for (done, p) in pages.iter().enumerate() {
        if !progress(Stage::Reading { done, total: pages.len() }) {
            return Err(OptimizeError::Cancelled);
        }
        smooth_page(doc, *p, tol, &work, &shared, report)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A quarter circle of `n` chords, radius `r`, as `m` and `l` operators.
    fn arc_content(n: usize, r: f64, prefix: &str) -> Vec<u8> {
        let mut s = format!("{prefix}{r} 0 m\n");
        for i in 1..=n {
            let a = std::f64::consts::FRAC_PI_2 * i as f64 / n as f64;
            s.push_str(&format!("{:.4} {:.4} l\n", r * a.cos(), r * a.sin()));
        }
        s.push_str("S\n");
        s.into_bytes()
    }

    fn smooth(data: &[u8], tol: f64) -> (Smoothed, Vec<u8>) {
        let parsed = parse(data);
        let s = smooth_ops(data, &parsed.ops, Matrix::IDENTITY, tol, &Work::new(DOC_WORK), &|_| None);
        let mut out = Vec::new();
        let mut at = 0;
        for (a, b, bytes) in &s.edits {
            out.extend_from_slice(&data[at..*a]);
            out.extend_from_slice(bytes);
            at = *b;
        }
        out.extend_from_slice(&data[at..]);
        (s, out)
    }

    #[test]
    fn an_arc_of_chords_becomes_a_curve_that_keeps_its_ends() {
        let data = arc_content(60, 100.0, "");
        let (s, out) = smooth(&data, 0.3);
        assert_eq!((s.curves, s.edits.len()), (1, 1), "{s:?}");
        assert!(out.len() < data.len());
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains(" c\n") && text.ends_with("S\n"), "{text}");
        // The last chord's end point is written as it was.
        assert!(text.contains("0.0000 100.0000 c") || text.contains("0 100 c"), "{text}");
    }

    #[test]
    fn a_dashed_run_is_left_alone() {
        let data = arc_content(60, 100.0, "[3 2] 0 d\n");
        assert!(smooth(&data, 0.1).0.edits.is_empty());
    }

    #[test]
    fn a_dash_from_a_graphics_state_is_left_alone() {
        let data = arc_content(60, 100.0, "/GS1 gs\n");
        let parsed = parse(&data);
        let s = smooth_ops(&data, &parsed.ops, Matrix::IDENTITY, 0.1, &Work::new(DOC_WORK), &|n| (n == b"GS1").then_some(true));
        assert!(s.edits.is_empty());
    }

    #[test]
    fn a_dash_set_after_the_run_but_before_the_paint_is_left_alone() {
        let drawn = String::from_utf8(arc_content(60, 100.0, "")).unwrap();
        let dashed = drawn.replace("S\n", "[3 2] 0 d S\n");
        assert!(smooth(dashed.as_bytes(), 0.1).0.edits.is_empty());
        let by_state = drawn.replace("S\n", "/GS1 gs S\n");
        let parsed = parse(by_state.as_bytes());
        let ext = |n: &[u8]| (n == b"GS1").then_some(true);
        let s = smooth_ops(by_state.as_bytes(), &parsed.ops, Matrix::IDENTITY, 0.1, &Work::new(DOC_WORK), &ext);
        assert!(s.edits.is_empty());
        // A dash that a restore undoes before the paint does not count.
        let restored = format!("[3 2] 0 d q [] 0 d {drawn}Q");
        assert_eq!(smooth(restored.as_bytes(), 0.1).0.edits.len(), 1);
        let undone = format!("q [3 2] 0 d Q {drawn}");
        assert_eq!(smooth(undone.as_bytes(), 0.1).0.edits.len(), 1);
    }

    #[test]
    fn a_short_run_is_left_alone() {
        let data = arc_content(3, 100.0, "");
        assert!(smooth(&data, 0.1).0.edits.is_empty());
    }

    #[test]
    fn a_non_finite_or_zero_tolerance_changes_nothing() {
        let data = arc_content(60, 100.0, "");
        for tol in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert!(smooth(&data, tol).0.edits.is_empty(), "{tol}");
        }
    }

    #[test]
    fn a_singular_matrix_is_left_alone() {
        let data = arc_content(60, 100.0, "0 0 0 0 0 0 cm\n");
        assert!(smooth(&data, 0.1).0.edits.is_empty());
    }

    #[test]
    fn huge_coordinates_are_left_alone() {
        let data = arc_content(60, 1.0e300, "");
        assert!(smooth(&data, 0.1).0.edits.is_empty());
    }

    #[test]
    fn a_square_drawn_with_corners_stays_lines() {
        let data = b"0 0 m 50 0 l 100 0 l 100 50 l 100 100 l 50 100 l 0 100 l 0 50 l 0 0 l S";
        let (s, out) = smooth(data, 0.1);
        assert_eq!(s.curves, 0, "{s:?}");
        assert!(!String::from_utf8_lossy(&out).contains(" c\n") && !String::from_utf8_lossy(&out).ends_with(" c"));
    }

    #[test]
    fn the_curve_stays_within_the_tolerance_under_a_scaled_matrix() {
        // The same arc drawn at 0.01 scale and magnified by `cm`: tolerance is on the page.
        let data = arc_content(60, 1.0, "100 0 0 100 0 0 cm\n");
        let (s, _) = smooth(&data, 0.3);
        assert_eq!(s.curves, 1, "{s:?}");
    }

    #[test]
    fn numbers_are_written_without_trailing_zeros() {
        let mut v = Vec::new();
        write_number(&mut v, 12.3400, 4);
        v.push(b' ');
        write_number(&mut v, -0.00001, 3);
        v.push(b' ');
        write_number(&mut v, 7.0, 0);
        assert_eq!(v, b"12.34 0 7");
    }
}
