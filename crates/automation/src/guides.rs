//! `guides_snap`: alignment-guide snapping without the GUI. Where a box moved on a page lines up with
//! the page and the boxes on it, and the guides the canvas would draw. Geometry is in points from
//! the top-left of the displayed page (y down), like every other tool; the snapping itself runs in
//! user space through the page's frame ([`pdfcraft_engine::guides::snap_user`]).

use pdfcraft_engine::guides::{Axis, Edge, Motion, SnapError, Target, UserSnapRequest, ViewRect, snap_user};
use pdfcraft_engine::{GuideSource, ObjectKind, ObjectTarget};
use serde_json::{Value, json};

use crate::{Args, Automation, Result, ToolError, failed};

fn bad(m: impl Into<String>) -> ToolError {
    ToolError::InvalidArgs(m.into())
}

/// Most boxes `ignore` may name.
const MAX_IGNORED: usize = 1000;

/// A box to leave out, as `ignore` names it.
enum Ignore {
    Source(GuideSource),
    /// Every widget of a field.
    Field(String),
}

impl Ignore {
    fn covers(&self, source: &GuideSource) -> bool {
        match (self, source) {
            (Ignore::Source(s), source) => s == source,
            (Ignore::Field(name), GuideSource::Field { name: n, .. }) => name == n,
            (Ignore::Field(_), _) => false,
        }
    }

    /// The entry as the caller wrote it, 1-based.
    fn describe(&self) -> String {
        match self {
            Ignore::Source(s) => source_json(s).to_string(),
            Ignore::Field(name) => json!({"kind": "field", "name": name}).to_string(),
        }
    }
}

fn positive(row: &serde_json::Map<String, Value>, key: &str) -> Result<Option<usize>> {
    row.get(key)
        .map(|v| {
            v.as_u64()
                .and_then(|i| i.checked_sub(1))
                .and_then(|i| usize::try_from(i).ok())
                .ok_or_else(|| bad(format!("ignore: {key} must be a positive integer")))
        })
        .transpose()
}

fn ignore_arg(a: &Args) -> Result<Vec<Ignore>> {
    let Some(v) = a.get("ignore") else { return Ok(Vec::new()) };
    let rows = v.as_array().filter(|r| r.len() <= MAX_IGNORED).ok_or_else(|| bad("ignore must be a list of at most 1000 boxes"))?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let row = row.as_object().ok_or_else(|| bad("each ignore entry must be an object with a kind"))?;
        if let Some(k) = row.keys().find(|k| !["kind", "index", "name", "widget"].contains(&k.as_str())) {
            return Err(bad(format!("ignore: unknown key {k}; an entry takes kind, index, name and widget")));
        }
        let kind = row.get("kind").and_then(Value::as_str).unwrap_or_default();
        let index = positive(row, "index")?;
        let widget = positive(row, "widget")?;
        let name = row.get("name").map(|n| n.as_str().map(str::to_owned).ok_or_else(|| bad("ignore: name must be a string"))).transpose()?;
        let object = |kind| index.map(|index| Ignore::Source(GuideSource::Object(ObjectTarget { kind, index })));
        let entry = match (kind, name) {
            ("text", None) => object(ObjectKind::Text),
            ("image", None) => object(ObjectKind::Image),
            ("added", None) => object(ObjectKind::Added),
            ("comment", None) => index.map(|i| Ignore::Source(GuideSource::Comment(i))),
            ("field", Some(name)) if index.is_none() => Some(match widget {
                Some(widget) => Ignore::Source(GuideSource::Field { name, widget }),
                None => Ignore::Field(name),
            }),
            _ => None,
        };
        if widget.is_some() && kind != "field" {
            return Err(bad("ignore: only a field takes a widget"));
        }
        out.push(entry.ok_or_else(|| {
            bad("ignore entries are {kind: text, image or added, index} from object_list, {kind: comment, index} from comment_list, or {kind: field, name, widget?}")
        })?);
    }
    Ok(out)
}

/// `resize`: the edges a resize handle drags, at most one across x and one across y.
fn motion_arg(a: &Args) -> Result<Motion> {
    let Some(v) = a.get("resize") else { return Ok(Motion::Move) };
    let wrong = || bad("resize lists the edges a handle drags: left or right, and top or bottom");
    let names = v.as_array().filter(|n| !n.is_empty() && n.len() <= 2).ok_or_else(wrong)?;
    let (mut x, mut y) = (None, None);
    for name in names {
        let (slot, edge) = match name.as_str() {
            Some("left") => (&mut x, Edge::Left),
            Some("right") => (&mut x, Edge::Right),
            Some("top") => (&mut y, Edge::Top),
            Some("bottom") => (&mut y, Edge::Bottom),
            _ => return Err(wrong()),
        };
        if slot.replace(edge).is_some() {
            return Err(wrong());
        }
    }
    Ok(Motion::Resize { x, y })
}

fn source_json(source: &GuideSource) -> Value {
    match source {
        GuideSource::Object(o) => json!({"kind": o.kind.as_str(), "index": o.index.saturating_add(1)}),
        GuideSource::Comment(i) => json!({"kind": "comment", "index": i.saturating_add(1)}),
        GuideSource::Field { name, widget } => json!({"kind": "field", "name": name, "widget": widget.saturating_add(1)}),
    }
}

fn round(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn rect_json(r: &ViewRect) -> Value {
    json!([round(r.x0), round(r.y0), round(r.x1), round(r.y1)])
}

impl Automation {
    pub(crate) fn guides_snap(&self, a: &Args) -> Result<Value> {
        let page = self.page(a)?;
        let doc = self.doc(a)?;
        let [x0, y0, x1, y1] = a.nums::<4>("rect")?.ok_or_else(|| bad("guides_snap needs rect [x0, y0, x1, y1] in displayed points"))?;
        let ignore = ignore_arg(a)?;
        let motion = motion_arg(a)?;
        let targets = doc.guide_targets(page).map_err(failed)?;
        let frame = targets.frame;
        let all = &targets.boxes;
        // An object can't be checked against a page whose objects couldn't be read; it is no target either way.
        let unread_object = |i: &Ignore| targets.objects_unread.is_some() && matches!(i, Ignore::Source(GuideSource::Object(_)));
        // A hidden widget is no target, but it is on the page.
        let on_page = |i: &Ignore| all.iter().map(|(s, _)| s).chain(&targets.hidden).any(|s| i.covers(s));
        if let Some(missing) = ignore.iter().find(|i| !unread_object(i) && !on_page(i)) {
            return Err(failed(format!(
                "ignore: {} is not on page {} (see object_list, comment_list and form_fields)",
                missing.describe(),
                page + 1
            )));
        }
        // Say which entries went unchecked, so a stale reference doesn't pass as a checked one.
        let unchecked: Vec<String> = ignore.iter().filter(|i| unread_object(i)).map(Ignore::describe).collect();
        let kept: Vec<&(GuideSource, [f64; 4])> = all.iter().filter(|(s, _)| !ignore.iter().any(|i| i.covers(s))).collect();
        let rects: Vec<[f64; 4]> = kept.iter().map(|(_, r)| *r).collect();
        let mut request = UserSnapRequest::new(frame.rect_to_user(&ViewRect::new(x0, y0, x1, y1)), frame, &rects);
        request.motion = motion;
        if let Some(zoom) = a.opt_num("zoom")? {
            request.zoom = zoom;
        }
        if let Some(tolerance) = a.opt_num("tolerance")? {
            request.tolerance_px = tolerance;
        }
        let s = match snap_user(&request) {
            Ok(user) => user.shown,
            Err(SnapError::Page) => return Err(failed(format!("page {} has no usable size to snap on", page + 1))),
            Err(e) => return Err(bad(e.to_string())),
        };
        let guides: Vec<Value> = s
            .guides
            .iter()
            .map(|g| {
                let (orientation, from, to) = match g.axis {
                    Axis::X => ("vertical", [g.position, g.from], [g.position, g.to]),
                    Axis::Y => ("horizontal", [g.from, g.position], [g.to, g.position]),
                };
                let target = match g.target {
                    Target::Page => json!({"kind": "page"}),
                    Target::Object(i) => kept.get(i).map_or(Value::Null, |(source, _)| source_json(source)),
                };
                json!({"orientation": orientation, "from": from.map(round), "to": to.map(round), "edge": g.moving.name(),
                    "target": target, "target_edge": g.target_edge.name()})
            })
            .collect();
        Ok(json!({
            "page": page + 1,
            "rect": rect_json(&s.rect),
            "offset": s.offset.map(round),
            "snapped": {"x": s.snapped[0], "y": s.snapped[1]},
            "guides": guides,
            "considered": s.considered,
            "truncated": s.truncated,
            "warnings": targets
                .objects_unread
                .iter()
                .map(|why| format!("paragraphs, artwork and added items were left out: {why}"))
                .chain((!unchecked.is_empty()).then(|| format!("ignore: {} could not be checked against the page, since its objects could not be read", unchecked.join(", "))))
                .collect::<Vec<_>>(),
        }))
    }
}
