//! Measurement tools share the engine's PDF user-space geometry and scale semantics.
use crate::{Args, Automation, Result, ToolError, failed};
use pdfcraft_engine::{
    Edit, Style,
    measure::{self, Kind, NewMeasurement, PageUnit, Scale, length::parse_length},
};
use serde_json::{Value, json};

/// The real-world `distance` and the scale's unit. A number is in `unit` (inches by default);
/// text is read as a drawing writes it (`55 5/8"`, `4'-7 1/2"`, `1200mm`), and a unit it names
/// becomes the scale's unit unless `unit` names a different one.
fn real_distance(a: &Args) -> Result<(Option<f64>, String)> {
    let unit = a.opt_str("unit")?;
    let Some(text) = a.get("distance").and_then(Value::as_str) else {
        return Ok((a.opt_num("distance")?, unit.unwrap_or("in").into()));
    };
    let typed = parse_length(text).map_err(failed)?;
    match (typed.unit.map(|u| u.label()), unit) {
        (Some(named), Some(given)) if !named.eq_ignore_ascii_case(given.trim()) => {
            Err(failed(format!("distance {text:?} is in {named} but unit is {given}; pass one or make them agree")))
        }
        (Some(named), _) => Ok((Some(typed.value), named.into())),
        (None, given) => Ok((Some(typed.value), given.unwrap_or("in").into())),
    }
}

/// A fitted circle in the page coordinates the caller's points are in (top-left origin, y down,
/// as displayed), like the points `measure_list` returns (#9393): the fit runs in PDF user space,
/// where y points up and the crop box, `/Rotate` and `/UserUnit` are not applied. The page's
/// transform is a turn and a uniform scale, so the radius and residual scale by its length factor.
fn circle_to_view(doc: &pdfcraft_engine::Document, page: usize, circle: &mut Option<measure::circle::Circle>) -> Result<()> {
    let Some(c) = circle.as_mut() else { return Ok(()) };
    let origin = doc.measurement_to_view(page, [0.0, 0.0]).map_err(failed)?;
    let unit = doc.measurement_to_view(page, [1.0, 0.0]).map_err(failed)?;
    let factor = measure::distance(origin, unit);
    c.center = doc.measurement_to_view(page, c.center).map_err(failed)?;
    c.radius *= factor;
    c.residual *= factor;
    Ok(())
}

impl Automation {
    fn measurement_points(&self, a: &Args) -> Result<(usize, Vec<measure::Point>)> {
        let page = self.page(a)?;
        let arr = a.get("points").and_then(Value::as_array).ok_or_else(|| ToolError::InvalidArgs("points must be arrays of [x,y]".into()))?;
        if arr.len() > measure::MAX_POINTS {
            return Err(ToolError::InvalidArgs("at most 2048 measurement vertices are allowed".into()));
        }
        let mut points = Vec::new();
        for p in arr {
            let pair = p.as_array().filter(|p| p.len() == 2).ok_or_else(|| failed("each measurement point needs two coordinates"))?;
            let x = pair.first().and_then(Value::as_f64).ok_or_else(|| failed("invalid x coordinate"))?;
            let y = pair.get(1).and_then(Value::as_f64).ok_or_else(|| failed("invalid y coordinate"))?;
            if !x.is_finite() || !y.is_finite() || x.abs() > 1e9 || y.abs() > 1e9 {
                return Err(failed("measurement coordinates must be finite and within 1e9 points"));
            }
            points.push(self.doc(a)?.measurement_to_user(page, [x, y]).map_err(failed)?);
        }
        Ok((page, points))
    }
    pub(crate) fn measurement_add(&mut self, a: &Args, kind: Kind) -> Result<Value> {
        let (page, points) = self.measurement_points(a)?;
        let at = points.first().copied().ok_or_else(|| failed("measurement needs points"))?;
        let scale = self.doc(a)?.measurement_scale(page, at).map_err(failed)?;
        let edit = Edit::AddMeasurement(NewMeasurement {
            page,
            kind,
            points,
            scale,
            style: Style { color: [0.0, 0.47, 0.84], ..Style::default() },
            label: a.opt_str("label")?.unwrap_or("").into(),
            author: a.opt_str("author")?.unwrap_or(super::comments::DEFAULT_AUTHOR).into(),
        });
        self.apply(a, edit)
    }
    pub(crate) fn measurement_info(&self, a: &Args) -> Result<Value> {
        let (page, points) = self.measurement_points(a)?;
        let kind = Kind::from_name(a.opt_str("type")?.unwrap_or("distance"))
            .ok_or_else(|| failed("type must be distance, perimeter, area, angle, radius or diameter"))?;
        let at = points.first().copied().ok_or_else(|| failed("measurement needs points"))?;
        let doc = self.doc(a)?;
        let drawing = doc
            .measurement_scale(page, at)
            .and_then(|scale| measure::reading(kind, &points, &scale).map(|reading| (reading, scale)).map_err(|e| e.to_string()));
        // On a map page, also the length or area on the Earth. A page whose viewports can't be
        // read has no map to measure on.
        let geodesic = match doc.geo_page(page).ok().and_then(|geo| geo.measure(kind, &points)) {
            Some(Ok(m)) => Some(json!(m)),
            Some(Err(why)) => Some(json!({"error":why})),
            None => None,
        };
        // A map's own geospatial measure dictionary is no drawing scale: there the geodesic
        // reading stands alone.
        let mut out = match (drawing, &geodesic) {
            (Ok((mut reading, scale)), _) => {
                circle_to_view(doc, page, &mut reading.circle)?;
                json!({"reading":reading,"scale":scale})
            }
            (Err(_), Some(_)) => json!({}),
            (Err(e), None) => return Err(failed(e)),
        };
        if let Some(g) = geodesic {
            out["geodesic"] = g;
        }
        Ok(out)
    }
    pub(crate) fn measurement_list(&self, a: &Args) -> Result<Value> {
        let doc = self.doc(a)?;
        let all = doc.measurements().map_err(failed)?;
        let only = match a.opt_int("page")? {
            Some(n) => {
                let n = u64::try_from(n).ok().filter(|n| *n >= 1).ok_or_else(|| ToolError::InvalidArgs("page must be 1 or more".into()))?;
                let pages = doc.info.pages.len() as u64;
                if n > pages {
                    return Err(ToolError::InvalidArgs(format!("page {n} is out of range: the document has {pages} pages")));
                }
                Some((n - 1) as usize)
            }
            None => None,
        };
        let measurements: Vec<Value> = all
            .measurements
            .iter()
            .filter(|m| only.is_none_or(|p| m.page == p))
            .map(|m| -> Result<Value> {
                let mut reading = m.reading.clone();
                circle_to_view(doc, m.page, &mut reading.circle)?;
                let mut v = json!(m);
                v["reading"] = json!(reading);
                v["page"] = json!(m.page + 1);
                v["index"] = json!(m.index + 1);
                let points = m.points.iter().map(|p| doc.measurement_to_view(m.page, *p).map_err(failed)).collect::<Result<Vec<_>>>()?;
                v["points"] = json!(points);
                Ok(v)
            })
            .collect::<Result<_>>()?;
        let unsupported: Vec<Value> = all
            .unsupported
            .iter()
            .filter(|u| only.is_none_or(|p| u.page == p))
            .map(|u| json!({"page":u.page.saturating_add(1),"index":u.index.saturating_add(1),"reason":u.reason}))
            .collect();
        Ok(json!({"count":measurements.len(),"measurements":measurements,"unsupported":unsupported,"truncated":all.truncated}))
    }
    pub(crate) fn measurement_scale(&mut self, a: &Args) -> Result<Value> {
        let page = self.page(a)?;
        let info = self.doc(a)?.info.pages.get(page).ok_or_else(|| failed("no such page"))?.clone();
        let precision = u8::try_from(a.opt_int("precision")?.unwrap_or(2)).map_err(|_| failed("precision must be between 0 and 6"))?;
        let (real, unit) = real_distance(a)?;
        let unit = unit.as_str();
        if ["points", "units_per_point", "page_distance"].iter().filter(|k| a.get(k).is_some()).count() > 1 {
            return Err(failed("pass one of calibration points, units_per_point or page_distance"));
        }
        if a.get("page_unit").is_some() && a.get("page_distance").is_none() {
            return Err(failed("page_unit is the unit of page_distance; pass page_distance too"));
        }
        let scale = if a.get("points").is_some() {
            let (_, points) = self.measurement_points(a)?;
            let [from, to] = points.as_slice() else {
                return Err(failed("scale calibration needs exactly two points"));
            };
            let length = real.ok_or_else(|| failed("calibration needs a real-world distance"))?;
            // The factor is per user-space unit; the ratio is worded per display point, which
            // spans `1 / UserUnit` of them.
            let scale = Scale::calibrate(*from, *to, length, unit, precision).map_err(failed)?;
            let per_point = scale.x / self.doc(a)?.page_user_unit(page);
            scale.worded_per_point(per_point).map_err(failed)?
        } else if let Some(page_distance) = a.opt_num("page_distance")? {
            // A ratio, "page_distance page_unit on the page = distance unit"; the page unit
            // defaults to the real-world one, as "1:50" means 1 mm = 50 mm.
            let page_unit = match a.opt_str("page_unit")? {
                Some(u) => PageUnit::from_label(u).ok_or_else(|| failed("page_unit must be pt, in, mm or cm"))?,
                None => PageUnit::from_label(unit).ok_or_else(|| failed("pass page_unit (pt, in, mm or cm) when unit is not one of them"))?,
            };
            let length = real.ok_or_else(|| failed("a scale ratio needs the real-world distance"))?;
            let from = self.doc(a)?.measurement_to_user(page, [0.0, 0.0]).map_err(failed)?;
            let to = self.doc(a)?.measurement_to_user(page, [1.0, 0.0]).map_err(failed)?;
            Scale::ratio(from, to, page_distance, page_unit, length, unit, precision).map_err(failed)?
        } else if let Some(factor) = a.opt_num("units_per_point")? {
            {
                let from = self.doc(a)?.measurement_to_user(page, [0.0, 0.0]).map_err(failed)?;
                let to = self.doc(a)?.measurement_to_user(page, [1.0, 0.0]).map_err(failed)?;
                Scale::calibrate(from, to, factor, unit, precision).and_then(|scale| scale.worded_per_point(factor)).map_err(failed)?
            }
        } else {
            let at = a.nums::<2>("at")?.unwrap_or([0.0, 0.0]);
            let [x, y] = self.doc(a)?.measurement_to_user(page, at).map_err(failed)?;
            return Ok(json!({"scale":self.doc(a)?.measurement_scale(page,[x,y]).map_err(failed)?}));
        };
        let rect = a.nums::<4>("rect")?.unwrap_or([0.0, 0.0, f64::from(info.width), f64::from(info.height)]);
        if rect.iter().any(|v| v.abs() > 1e9) {
            return Err(failed("viewport coordinates must be within 1e9 points"));
        }
        let from = self.doc(a)?.measurement_to_user(page, [rect[0], rect[1]]).map_err(failed)?;
        let to = self.doc(a)?.measurement_to_user(page, [rect[2], rect[3]]).map_err(failed)?;
        let bbox = [from[0].min(to[0]), from[1].min(to[1]), from[0].max(to[0]), from[1].max(to[1])];
        let mut out = self
            .apply(a, Edit::SetMeasurementScale { page, bbox, name: a.opt_str("name")?.unwrap_or("Drawing scale").into(), scale: scale.clone() })?;
        out["scale"] = json!(scale);
        Ok(out)
    }
    pub(crate) fn measurement_snap(&self, a: &Args) -> Result<Value> {
        let page = self.page(a)?;
        let at = a.nums::<2>("at")?.ok_or_else(|| failed("snapping needs at"))?;
        // Reject a bad tolerance before the page's geometry is extracted: it is the argument
        // that decides how much of it is read.
        let tolerance = a.opt_num("tolerance")?.unwrap_or(6.0);
        if !tolerance.is_finite() || !(0.0..=10_000.0).contains(&tolerance) {
            return Err(ToolError::InvalidArgs("tolerance must be finite, 0 or more, and no more than 10000 points".into()));
        }
        let [x, y] = self.doc(a)?.measurement_to_user(page, at).map_err(failed)?;
        let geometry = self.doc(a)?.measurement_paths(page).map_err(failed)?;
        let options = measure::snap::SnapOptions {
            endpoints: a.opt_bool("endpoints")?.unwrap_or(true),
            midpoints: a.opt_bool("midpoints")?.unwrap_or(true),
            intersections: a.opt_bool("intersections")?.unwrap_or(true),
            paths: a.opt_bool("paths")?.unwrap_or(true),
        };
        let adjacent = self.doc(a)?.measurement_to_user(page, [at[0] + tolerance, at[1]]).map_err(failed)?;
        let tolerance = measure::distance([x, y], adjacent);
        let intersection_limited = options.intersections && geometry.intersection_limited([x, y], tolerance);
        let hit = geometry.snap([x, y], tolerance, options).map_err(failed)?;
        let snap = hit
            .map(|s| -> Result<Value> {
                let point = self.doc(a)?.measurement_to_view(page, s.point).map_err(failed)?;
                Ok(json!({"point":point,"kind":s.kind,"distance":measure::distance(at,point)}))
            })
            .transpose()?;
        Ok(json!({"snap":snap,"truncated":geometry.truncated,"intersection_limited":intersection_limited,"segments":geometry.segment_count()}))
    }
    pub(crate) fn measurement_geo(&self, a: &Args) -> Result<Value> {
        let page = self.page(a)?;
        let doc = self.doc(a)?;
        let geo = doc.geo_page(page).map_err(failed)?;
        let location = match a.nums::<2>("at")? {
            Some(at) => {
                let user = doc.measurement_to_user(page, at).map_err(failed)?;
                Some(geo.locate(user))
            }
            None => None,
        };
        let point = match (a.opt_num("lat")?, a.opt_num("lon")?) {
            (Some(lat), Some(lon)) => {
                if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
                    return Err(failed("lat must be between -90 and 90 and lon between -180 and 180"));
                }
                Some(geo.find(lat, lon).map(|p| doc.measurement_to_view(page, p)).transpose().map_err(failed)?)
            }
            (None, None) => None,
            _ => return Err(failed("pass both lat and lon")),
        };
        let viewports = geo
            .viewports
            .iter()
            .map(|v| -> Value {
                let [x0, y0, x1, y1] = v.bbox;
                let corners = [[x0, y0], [x1, y1], [x0, y1], [x1, y0]].map(|c| doc.measurement_to_view(page, c));
                let corners = corners.into_iter().collect::<std::result::Result<Vec<_>, _>>();
                // A rectangle that can't be shown in display coordinates is reported on its own
                // viewport; the rest of the page still answers.
                let mut out = match corners {
                    Ok(corners) => {
                        let (lo, hi) = corners.iter().fold(([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]), |(lo, hi), c| {
                            ([lo[0].min(c[0]), lo[1].min(c[1])], [hi[0].max(c[0]), hi[1].max(c[1])])
                        });
                        json!({"name":v.name,"rect":[lo[0],lo[1],hi[0],hi[1]]})
                    }
                    Err(e) => json!({"name":v.name,"rect":null,"rect_error":e.to_string()}),
                };
                match &v.kind {
                    measure::geo::ViewportKind::Geo(r) => {
                        out["crs"] = json!(r.crs);
                        out["method"] = json!(r.method);
                        if let Some(note) = &r.note {
                            out["note"] = json!(note);
                        }
                    }
                    measure::geo::ViewportKind::Unsupported(why) => out["unsupported"] = json!(why),
                    measure::geo::ViewportKind::Other => out["scale"] = json!(true),
                }
                out
            })
            .collect::<Vec<_>>();
        let mut out = json!({"georeferenced":geo.georeferenced(),"viewports":viewports});
        if let Some(location) = location {
            out["location"] = json!(location);
        }
        if let Some(point) = point {
            out["point"] = json!(point);
        }
        Ok(out)
    }
    pub(crate) fn measurement_export(&self, a: &Args) -> Result<Value> {
        let all = self.doc(a)?.measurements().map_err(failed)?;
        let csv = measure::csv(&all.measurements);
        let target = self.resolve(a.str("out")?, true)?;
        crate::write_atomic(&target, csv.as_bytes())?;
        Ok(json!({"path":target,"count":all.measurements.len(),"unsupported":all.unsupported.len(),"truncated":all.truncated}))
    }
}
