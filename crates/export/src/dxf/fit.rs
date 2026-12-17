//! Curve fitting and coordinate transformation from walked PDF paths to DXF entities.

use craft_dxf::model::write::Format as DxfVersion;
use craft_dxf::model::{Color, Common, Entity, EntityKind, Lineweight, LwPolyline, LwVertex, Point, Spline, Text};

use super::walk::{Pt, Seg, Subpath, TextRun};
use super::{DxfError, DxfOutcome};

/// Fit options derived from caller [`super::DxfOptions`].
#[derive(Clone, Copy, Debug)]
pub(crate) struct FitConfig {
    /// Total multiplier from PDF display points to target DXF units.
    pub total_scale: f64,
    pub version: DxfVersion,
    pub arc_fitting: bool,
    /// Arc / flattening tolerance in PDF display points (must be finite and `> 0.0`).
    pub tol_pt: f64,
    pub preserve_layers: bool,
    pub point_cap: usize,
}

/// Output counts and fitted entities produced for one page.
pub(crate) struct FittedPage {
    pub entities: Vec<Entity>,
    pub extents: [f64; 4],
    pub truncated: bool,
    pub polylines: usize,
    pub circles: usize,
    pub arcs: usize,
    pub splines: usize,
    pub flattened_cubics: usize,
    pub text_entities: usize,
}

struct ArcFit {
    center: Pt,
    radius: f64,
    start_angle_deg: f64,
    end_angle_deg: f64,
    /// Positive for CCW in display space, negative for CW.
    signed_sweep_deg: f64,
}

pub(crate) fn fit_page(subpaths: &[Subpath], text_runs: &[TextRun], cfg: FitConfig) -> Result<FittedPage, DxfError> {
    let mut out = FittedPage {
        entities: Vec::new(),
        extents: [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY],
        truncated: false,
        polylines: 0,
        circles: 0,
        arcs: 0,
        splines: 0,
        flattened_cubics: 0,
        text_entities: 0,
    };
    let mut points_used = 0usize;

    for sub in subpaths {
        if out.truncated {
            break;
        }
        fit_subpath(sub, cfg, &mut points_used, &mut out)?;
    }
    for run in text_runs {
        if out.truncated {
            break;
        }
        fit_text_run(run, cfg, &mut points_used, &mut out)?;
    }

    if !out.extents[0].is_finite() {
        out.extents = [0.0, 0.0, 0.0, 0.0];
    }
    Ok(out)
}

fn entity_common(layer: &str, color: Option<[u8; 3]>, line_width_pt: Option<f64>, preserve_layers: bool) -> Common {
    let dxf_layer = if preserve_layers { layer.to_string() } else { "0".to_string() };
    let dxf_color = match color {
        // Pure black or pure white PDF ink uses ACI 7 so lines remain visible in CAD viewers
        // regardless of dark vs light canvas background.
        Some([0, 0, 0]) | Some([255, 255, 255]) => Color::Index(7),
        Some(rgb) => Color::Rgb(rgb),
        None => Color::ByLayer,
    };
    let lineweight = line_width_pt.map_or(Lineweight::ByLayer, |w_pt| {
        let hundredths_mm = (w_pt * (25.4 / 72.0) * 100.0).round().clamp(0.0, 211.0) as u16;
        Lineweight::Hundredths(nearest_standard_lineweight(hundredths_mm))
    });
    Common {
        handle: None,
        owner: None,
        layer: dxf_layer,
        linetype: None,
        color: dxf_color,
        lineweight,
        ltscale: 1.0,
        visible: true,
        paper_space: false,
        transparency: craft_dxf::model::Transparency::ByLayer,
        thickness: 0.0,
        extrusion: [0.0, 0.0, 1.0],
        plot_style: None,
    }
}

fn nearest_standard_lineweight(val: u16) -> u16 {
    const TABLE: [u16; 24] = [0, 5, 9, 13, 15, 18, 20, 25, 30, 35, 40, 50, 53, 60, 70, 80, 90, 100, 106, 120, 140, 158, 200, 211];
    TABLE.iter().copied().min_by_key(|&w| w.abs_diff(val)).unwrap_or(25)
}

fn scale_pt(p: Pt, scale: f64) -> Result<Pt, DxfError> {
    let sx = p[0] * scale;
    let sy = p[1] * scale;
    if !sx.is_finite() || !sy.is_finite() {
        return Err(DxfError::BadOptions("drawing scale overflows coordinates".into()));
    }
    Ok([sx, sy])
}

fn point3(p: Pt) -> Point {
    [p[0], p[1], 0.0]
}

fn include_extent(extents: &mut [f64; 4], p: Pt) {
    extents[0] = extents[0].min(p[0]);
    extents[1] = extents[1].min(p[1]);
    extents[2] = extents[2].max(p[0]);
    extents[3] = extents[3].max(p[1]);
}

fn include_circle_extent(extents: &mut [f64; 4], c: Pt, r: f64) {
    extents[0] = extents[0].min(c[0] - r);
    extents[1] = extents[1].min(c[1] - r);
    extents[2] = extents[2].max(c[0] + r);
    extents[3] = extents[3].max(c[1] + r);
}

fn fit_text_run(run: &TextRun, cfg: FitConfig, points_used: &mut usize, out: &mut FittedPage) -> Result<(), DxfError> {
    if *points_used + 2 > cfg.point_cap {
        out.truncated = true;
        return Ok(());
    }
    let pos = scale_pt(run.position, cfg.total_scale)?;
    let height = run.height_pt * cfg.total_scale;
    if !height.is_finite() || height <= 0.0 {
        return Err(DxfError::BadOptions("drawing scale overflows text height".into()));
    }
    *points_used += 2;
    include_extent(&mut out.extents, pos);
    let common = entity_common(&run.layer, run.color, None, cfg.preserve_layers);
    out.entities.push(Entity {
        common,
        kind: EntityKind::Text(Text {
            insert: point3(pos),
            align: None,
            height,
            value: run.text.clone(),
            rotation: run.rotation_deg,
            width_factor: 1.0,
            oblique: 0.0,
            style: "Standard".to_string(),
            generation: 0,
            halign: 0,
            valign: 0,
        }),
    });
    out.text_entities += 1;
    Ok(())
}

fn fit_subpath(sub: &Subpath, cfg: FitConfig, points_used: &mut usize, out: &mut FittedPage) -> Result<(), DxfError> {
    let common = entity_common(&sub.layer, sub.color, sub.line_width_pt, cfg.preserve_layers);
    if cfg.arc_fitting
        && sub.closed
        && let Some(circle) = fit_circle(sub.start, &sub.segments, cfg.tol_pt)
    {
        return emit_circle(circle, &common, cfg, points_used, out);
    }

    let mut cur = sub.start;
    let mut line_pts: Vec<Pt> = Vec::new();
    let mut broke_at_curve = false;

    for seg in &sub.segments {
        if out.truncated {
            return Ok(());
        }
        match *seg {
            Seg::Line(end) => {
                if line_pts.is_empty() {
                    line_pts.push(cur);
                }
                line_pts.push(end);
                cur = end;
            }
            Seg::Cubic(c1, c2, end) => {
                if cfg.arc_fitting
                    && let Some(arc) = fit_arc(cur, c1, c2, end, cfg.tol_pt)
                {
                    if !line_pts.is_empty() {
                        flush_polyline(&line_pts, false, &common, cfg, points_used, out)?;
                        line_pts.clear();
                    }
                    broke_at_curve = true;
                    emit_arc(arc, &common, cfg, points_used, out)?;
                    cur = end;
                    continue;
                }
                if cfg.version >= DxfVersion::R13 {
                    if !line_pts.is_empty() {
                        flush_polyline(&line_pts, false, &common, cfg, points_used, out)?;
                        line_pts.clear();
                    }
                    broke_at_curve = true;
                    emit_spline([cur, c1, c2, end], &common, cfg, points_used, out)?;
                    cur = end;
                } else {
                    let chords = flatten_cubic(cur, c1, c2, end, cfg.tol_pt);
                    if chords.is_empty() {
                        out.truncated = true;
                        return Ok(());
                    }
                    if line_pts.is_empty() {
                        line_pts.push(cur);
                    }
                    if *points_used + line_pts.len() + chords.len() + 1 > cfg.point_cap {
                        if !line_pts.is_empty() {
                            flush_polyline(&line_pts, false, &common, cfg, points_used, out)?;
                        }
                        out.truncated = true;
                        return Ok(());
                    }
                    line_pts.extend(chords);
                    out.flattened_cubics += 1;
                    cur = end;
                }
            }
        }
    }

    if sub.closed && broke_at_curve && dist(cur, sub.start) > 1e-6 {
        if line_pts.is_empty() {
            line_pts.push(cur);
        }
        line_pts.push(sub.start);
        flush_polyline(&line_pts, false, &common, cfg, points_used, out)?;
    } else if !line_pts.is_empty() {
        let closed_poly = sub.closed && !broke_at_curve;
        flush_polyline(&line_pts, closed_poly, &common, cfg, points_used, out)?;
    }
    Ok(())
}

fn flush_polyline(pts: &[Pt], closed: bool, common: &Common, cfg: FitConfig, points_used: &mut usize, out: &mut FittedPage) -> Result<(), DxfError> {
    if pts.len() < 2 {
        return Ok(());
    }
    let cost = pts.len() + 1;
    if *points_used + cost > cfg.point_cap {
        out.truncated = true;
        return Ok(());
    }
    let mut vertices = Vec::with_capacity(pts.len());
    for &p in pts {
        let sp = scale_pt(p, cfg.total_scale)?;
        include_extent(&mut out.extents, sp);
        vertices.push(LwVertex { x: sp[0], y: sp[1], bulge: 0.0, start_width: 0.0, end_width: 0.0 });
    }
    *points_used += cost;
    out.entities.push(Entity {
        common: common.clone(),
        kind: EntityKind::LwPolyline(LwPolyline { vertices, closed, plinegen: false, const_width: 0.0, elevation: 0.0 }),
    });
    out.polylines += 1;
    Ok(())
}

fn emit_circle(arc: ArcFit, common: &Common, cfg: FitConfig, points_used: &mut usize, out: &mut FittedPage) -> Result<(), DxfError> {
    if *points_used + 2 > cfg.point_cap {
        out.truncated = true;
        return Ok(());
    }
    let center = scale_pt(arc.center, cfg.total_scale)?;
    let radius = arc.radius * cfg.total_scale;
    if !radius.is_finite() || radius <= 0.0 {
        return Err(DxfError::BadOptions("drawing scale overflows circle radius".into()));
    }
    *points_used += 2;
    include_circle_extent(&mut out.extents, center, radius);
    out.entities.push(Entity { common: common.clone(), kind: EntityKind::Circle { center: point3(center), radius } });
    out.circles += 1;
    Ok(())
}

fn emit_arc(arc: ArcFit, common: &Common, cfg: FitConfig, points_used: &mut usize, out: &mut FittedPage) -> Result<(), DxfError> {
    if *points_used + 2 > cfg.point_cap {
        out.truncated = true;
        return Ok(());
    }
    let center = scale_pt(arc.center, cfg.total_scale)?;
    let radius = arc.radius * cfg.total_scale;
    if !radius.is_finite() || radius <= 0.0 {
        return Err(DxfError::BadOptions("drawing scale overflows arc radius".into()));
    }
    *points_used += 2;
    include_circle_extent(&mut out.extents, center, radius);
    out.entities.push(Entity {
        common: common.clone(),
        kind: EntityKind::Arc { center: point3(center), radius, start_angle: arc.start_angle_deg, end_angle: arc.end_angle_deg },
    });
    out.arcs += 1;
    Ok(())
}

fn emit_spline(pts: [Pt; 4], common: &Common, cfg: FitConfig, points_used: &mut usize, out: &mut FittedPage) -> Result<(), DxfError> {
    if *points_used + 5 > cfg.point_cap {
        out.truncated = true;
        return Ok(());
    }
    let mut control = Vec::with_capacity(4);
    for pt in pts {
        let sp = scale_pt(pt, cfg.total_scale)?;
        include_extent(&mut out.extents, sp);
        control.push(point3(sp));
    }
    *points_used += 5;
    out.entities.push(Entity {
        common: common.clone(),
        kind: EntityKind::Spline(Spline {
            degree: 3,
            flags: 8,
            knots: vec![0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0],
            control,
            weights: Vec::new(),
            fit: Vec::new(),
            start_tangent: None,
            end_tangent: None,
            fit_tolerance: 0.0,
        }),
    });
    out.splines += 1;
    Ok(())
}

fn dist(a: Pt, b: Pt) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

fn eval_cubic(p0: Pt, p1: Pt, p2: Pt, p3: Pt, t: f64) -> Pt {
    let u = 1.0 - t;
    let u2 = u * u;
    let t2 = t * t;
    let b0 = u2 * u;
    let b1 = 3.0 * u2 * t;
    let b2 = 3.0 * u * t2;
    let b3 = t2 * t;
    [b0 * p0[0] + b1 * p1[0] + b2 * p2[0] + b3 * p3[0], b0 * p0[1] + b1 * p1[1] + b2 * p2[1] + b3 * p3[1]]
}

fn circumcircle(a: Pt, b: Pt, c: Pt) -> Option<(Pt, f64)> {
    let d = 2.0 * (a[0] * (b[1] - c[1]) + b[0] * (c[1] - a[1]) + c[0] * (a[1] - b[1]));
    if !d.is_finite() || d.abs() < 1e-9 {
        return None;
    }
    let a2 = a[0] * a[0] + a[1] * a[1];
    let b2 = b[0] * b[0] + b[1] * b[1];
    let c2 = c[0] * c[0] + c[1] * c[1];
    let ux = (a2 * (b[1] - c[1]) + b2 * (c[1] - a[1]) + c2 * (a[1] - b[1])) / d;
    let uy = (a2 * (c[0] - b[0]) + b2 * (a[0] - c[0]) + c2 * (b[0] - a[0])) / d;
    let r = dist([ux, uy], a);
    (ux.is_finite() && uy.is_finite() && r.is_finite() && r > 1e-6).then_some(([ux, uy], r))
}

fn signed_angle_delta(from_deg: f64, to_deg: f64) -> f64 {
    let mut d = (to_deg - from_deg).rem_euclid(360.0);
    if d > 180.0 {
        d -= 360.0;
    }
    d
}

fn fit_arc(p0: Pt, p1: Pt, p2: Pt, p3: Pt, tol_pt: f64) -> Option<ArcFit> {
    let mid = eval_cubic(p0, p1, p2, p3, 0.5);
    let (center, radius) = circumcircle(p0, mid, p3)?;
    let samples: [f64; 6] = [0.125, 0.25, 0.375, 0.625, 0.75, 0.875];
    let mut prev_ang = (p0[1] - center[1]).atan2(p0[0] - center[0]).to_degrees().rem_euclid(360.0);
    let mut signed_sweep = 0.0;
    let mut dir_sign = 0.0_f64;

    for t in samples.into_iter().chain(std::iter::once(1.0)) {
        let pt = if (t - 1.0).abs() < f64::EPSILON { p3 } else { eval_cubic(p0, p1, p2, p3, t) };
        if (dist(pt, center) - radius).abs() > tol_pt {
            return None;
        }
        let ang = (pt[1] - center[1]).atan2(pt[0] - center[0]).to_degrees().rem_euclid(360.0);
        let step = signed_angle_delta(prev_ang, ang);
        if step.abs() > 1e-6 {
            if dir_sign == 0.0 {
                dir_sign = step.signum();
            } else if step.signum() != dir_sign {
                return None;
            }
        }
        signed_sweep += step;
        prev_ang = ang;
    }

    if signed_sweep.abs() < 1e-3 || signed_sweep.abs() > 185.0 {
        return None;
    }
    let a0 = (p0[1] - center[1]).atan2(p0[0] - center[0]).to_degrees().rem_euclid(360.0);
    let a1 = (p3[1] - center[1]).atan2(p3[0] - center[0]).to_degrees().rem_euclid(360.0);
    // DXF ARC always sweeps counter-clockwise from start_angle to end_angle.
    let (start_angle_deg, end_angle_deg) = if signed_sweep >= 0.0 { (a0, a1) } else { (a1, a0) };
    Some(ArcFit { center, radius, start_angle_deg, end_angle_deg, signed_sweep_deg: signed_sweep })
}

fn fit_circle(start: Pt, segments: &[Seg], tol_pt: f64) -> Option<ArcFit> {
    if segments.len() < 2 {
        return None;
    }
    let mut cur = start;
    let mut ref_center: Option<Pt> = None;
    let mut ref_radius = 0.0_f64;
    let mut signed_total = 0.0_f64;
    let mut winding = 0.0_f64;

    for seg in segments {
        let Seg::Cubic(c1, c2, end) = *seg else {
            return None;
        };
        let arc = fit_arc(cur, c1, c2, end, tol_pt)?;
        if let Some(rc) = ref_center {
            if dist(rc, arc.center) > tol_pt * 2.0 || (ref_radius - arc.radius).abs() > tol_pt * 2.0 {
                return None;
            }
        } else {
            ref_center = Some(arc.center);
            ref_radius = arc.radius;
        }
        let seg_sign = arc.signed_sweep_deg.signum();
        // Enforce consistent winding direction so back-and-forth arcs never collapse to a circle (#8741 review note #3).
        if winding == 0.0 {
            winding = seg_sign;
        } else if seg_sign != winding {
            return None;
        }
        signed_total += arc.signed_sweep_deg;
        cur = end;
    }

    if dist(cur, start) > tol_pt * 2.0 {
        return None;
    }
    if (signed_total.abs() - 360.0).abs() > 2.0 {
        return None;
    }
    ref_center.map(|center| ArcFit { center, radius: ref_radius, start_angle_deg: 0.0, end_angle_deg: 360.0, signed_sweep_deg: signed_total })
}

/// Flatten a cubic Bezier into chord endpoints using Wang's theorem.
fn flatten_cubic(p0: Pt, p1: Pt, p2: Pt, p3: Pt, tol_pt: f64) -> Vec<Pt> {
    let lx = (p0[0] - 2.0 * p1[0] + p2[0]).hypot(p0[1] - 2.0 * p1[1] + p2[1]);
    let rx = (p1[0] - 2.0 * p2[0] + p3[0]).hypot(p1[1] - 2.0 * p2[1] + p3[1]);
    let l = lx.max(rx);
    let n_f = (0.75 * l / tol_pt).sqrt().ceil();
    if !n_f.is_finite() || n_f < 1.0 || n_f > 65_536.0 {
        return if l == 0.0 { vec![p3] } else { Vec::new() };
    }
    let n = (n_f as usize).max(1);
    let mut out = Vec::with_capacity(n);
    for i in 1..n {
        out.push(eval_cubic(p0, p1, p2, p3, i as f64 / n as f64));
    }
    out.push(p3);
    out
}

pub(crate) fn into_outcome(
    fitted: FittedPage,
    layers: Vec<String>,
    skipped_text: usize,
    skipped_images: usize,
    unreadable_streams: usize,
    walk_truncated: bool,
) -> DxfOutcome {
    let entities = fitted.polylines + fitted.circles + fitted.arcs + fitted.splines + fitted.text_entities;
    DxfOutcome {
        entities,
        layers,
        polylines: fitted.polylines,
        circles: fitted.circles,
        arcs: fitted.arcs,
        splines: fitted.splines,
        text_entities: fitted.text_entities,
        skipped_text,
        skipped_images,
        unreadable_streams,
        flattened_cubics: fitted.flattened_cubics,
        truncated: walk_truncated || fitted.truncated,
    }
}
