//! Centre lines between two picked lines, and centre marks on circles.
use crate::{Args, Automation, Result, ToolError, failed};
use pdfcraft_engine::{
    Edit,
    measure::{
        Point,
        centre::{self, Geometry, Mark, MarkSize, NewCentre, ParallelPolicy, PickedLine, Relation, Standard},
    },
};
use serde_json::{Value, json};

impl Automation {
    /// A display-space `[x, y]` as a user-space point on `page`.
    fn centre_point(&self, a: &Args, page: usize, v: Option<&Value>, what: &str) -> Result<Point> {
        let wrong = || ToolError::InvalidArgs(format!("{what} must be [x, y], finite and within 1e9 points"));
        let pair = v.and_then(Value::as_array).filter(|p| p.len() == 2).ok_or_else(wrong)?;
        let x = pair.first().and_then(Value::as_f64).filter(|x| x.is_finite() && x.abs() <= 1e9).ok_or_else(wrong)?;
        let y = pair.get(1).and_then(Value::as_f64).filter(|y| y.is_finite() && y.abs() <= 1e9).ok_or_else(wrong)?;
        self.doc(a)?.measurement_to_user(page, [x, y]).map_err(failed)
    }
    /// Points in one of `page`'s user-space units: lengths given in points are divided by it.
    fn centre_unit(&self, a: &Args, page: usize) -> Result<f64> {
        Ok(self.doc(a)?.page_user_unit(page))
    }
    /// The look both tools share: standard, line-type scale, width and author, the lengths
    /// turned from points into user space.
    fn centre_new(&self, a: &Args, page: usize, geometry: Geometry) -> Result<NewCentre> {
        let mut new = NewCentre::new(page, geometry);
        new.user_unit = self.centre_unit(a, page)?;
        if let Some(s) = a.opt_str("standard")? {
            new.standard = Standard::from_name(s).ok_or_else(|| failed("standard must be ansi or iso"))?;
        }
        new.line_type_scale = a.opt_num("line_type_scale")?.unwrap_or(1.0);
        new.style.width = a.opt_num("width")?.unwrap_or(centre::DEFAULT_WIDTH) / new.user_unit;
        new.text_height = a.opt_num("text_height")?.unwrap_or(centre::DEFAULT_TEXT_HEIGHT) / new.user_unit;
        new.author = a.opt_str("author")?.unwrap_or(super::comments::DEFAULT_AUTHOR).into();
        Ok(new)
    }
    pub(crate) fn centre_line_add(&mut self, a: &Args) -> Result<Value> {
        let page = self.page(a)?;
        let lines = a
            .get("lines")
            .and_then(Value::as_array)
            .filter(|l| l.len() == 2)
            .ok_or_else(|| failed("lines must be two lines, each [[x, y], [x, y]]"))?;
        let picks = a.get("picks").and_then(Value::as_array);
        if a.get("picks").is_some() && picks.is_none_or(|p| p.len() != 2) {
            return Err(failed("picks must be one [x, y] per line"));
        }
        let mut picked = Vec::with_capacity(2);
        for (i, l) in lines.iter().enumerate() {
            let ends = l.as_array().filter(|e| e.len() == 2).ok_or_else(|| failed("each line must be [[x, y], [x, y]]"))?;
            let start = self.centre_point(a, page, ends.first(), "a line end")?;
            let end = self.centre_point(a, page, ends.get(1), "a line end")?;
            let pick = picks.map(|p| self.centre_point(a, page, p.get(i), "a pick")).transpose()?;
            picked.push(PickedLine::new(start, end, pick));
        }
        let [first, second] = picked.as_slice() else { return Err(failed("lines must be two lines")) };
        let policy = ParallelPolicy {
            epsilon_degrees: a.opt_num("parallel_degrees")?.unwrap_or(centre::DEFAULT_PARALLEL_DEGREES),
            force_parallel: a.opt_bool("force_parallel")?.unwrap_or(false),
        };
        let unit = self.centre_unit(a, page)?;
        let overshoot = a.opt_num("overshoot")?.unwrap_or(centre::DEFAULT_OVERSHOOT) / unit;
        let fit = centre::centre_line(first, second, policy, overshoot).map_err(failed)?;
        let new = self.centre_new(a, page, Geometry::Line { from: fit.from, to: fit.to })?;
        let dash = new.fitted_dash(pdfcraft_engine::measure::distance(fit.from, fit.to)).1;
        let mut out = self.apply(a, Edit::AddCentreGeometry(new))?;
        let doc = self.doc(a)?;
        out["centre_line"] = json!(fit);
        out["centre_line"]["from"] = json!(doc.measurement_to_view(page, fit.from).map_err(failed)?);
        out["centre_line"]["to"] = json!(doc.measurement_to_view(page, fit.to).map_err(failed)?);
        out["centre_line"]["dash"] = json!(dash);
        out["centre_line"]["overlap"] = json!(fit.overlap * unit);
        match fit.relation {
            Relation::Parallel { distance } => out["centre_line"]["distance"] = json!(distance * unit),
            Relation::Angled { apex, .. } => out["centre_line"]["apex"] = json!(doc.measurement_to_view(page, apex).map_err(failed)?),
            Relation::Collinear => {}
        }
        Ok(out)
    }
    pub(crate) fn centre_mark_add(&mut self, a: &Args) -> Result<Value> {
        let page = self.page(a)?;
        let centre = self.centre_point(a, page, a.get("centre"), "centre")?;
        let unit = self.centre_unit(a, page)?;
        let radius = a.opt_num("radius")?.ok_or_else(|| failed("radius is required"))? / unit;
        let size = |key: &str| -> Result<Option<MarkSize>> {
            a.opt_str(key)?
                .map(|s| match MarkSize::parse(s) {
                    Some(MarkSize::Fixed(pt)) => Ok(MarkSize::Fixed(pt / unit)),
                    Some(m) => Ok(m),
                    None => Err(failed(format!("{key} must be text:<factor> or fixed:<points>, above 0"))),
                })
                .transpose()
        };
        let mark = Mark {
            angle: a.opt_num("angle")?.unwrap_or(0.0),
            size: size("size")?.unwrap_or_default(),
            extension_lines: a.opt_bool("extension_lines")?.unwrap_or(false),
            gap: size("gap")?,
            extension: size("extension")?,
            line_font: a.opt_bool("line_font")?.unwrap_or(false),
            ..Mark::new(centre, radius)
        };
        let new = self.centre_new(a, page, Geometry::Mark(mark))?;
        let strokes = mark.segments(new.text_height).len();
        let mut out = self.apply(a, Edit::AddCentreGeometry(new))?;
        out["centre_mark"] = json!({"extension_lines_drawn": strokes > 2});
        Ok(out)
    }
    /// Saved centre lines and marks for `measure_list`, in display coordinates.
    pub(crate) fn centre_listing(&self, a: &Args, only: Option<usize>) -> Result<(Vec<Value>, bool)> {
        let doc = self.doc(a)?;
        let (saved, truncated) = doc.centre_geometry().map_err(failed)?;
        let items = saved
            .iter()
            .filter(|s| only.is_none_or(|p| s.page == p))
            .map(|s| -> Result<Value> {
                let mut v = json!(s);
                v["page"] = json!(s.page.saturating_add(1));
                v["index"] = json!(s.index.saturating_add(1));
                let points = s.points.iter().map(|p| doc.measurement_to_view(s.page, *p).map_err(failed)).collect::<Result<Vec<_>>>()?;
                v["points"] = json!(points);
                if let Some(arm) = s.arm {
                    v["arm"] = json!(arm * doc.page_user_unit(s.page));
                }
                Ok(v)
            })
            .collect::<Result<_>>()?;
        Ok((items, truncated))
    }
}
