use super::error::{Result, ToolError};
use std::collections::BTreeSet;

use super::{Document, Value, comments, json};

/// How far from the page's corner a bookmark's position may be given, in points (a PDF page is at
/// most 14 400 across).
const MAX_BOOKMARK_POSITION: f64 = 1_000_000.0;

/// Bound the number of outline walks per batch. A colour and a style
/// change each resolve the bookmark independently.
pub(crate) const MAX_STYLE_PATHS: usize = 64;
pub(crate) const MAX_STYLE_DEPTH: usize = 32;

// ---- JSON helpers ----------------------------------------------------------------------------

/// The most bookmark levels `bookmark_from_text_styles` takes.
const MAX_STYLE_LEVELS: usize = 9;

/// bookmark_from_text_styles' `levels`: one style per bookmark level, the first level 1, each
/// `{ font, size, bold, italic }` as text_styles lists them.
pub(crate) fn text_style_levels(a: &Args) -> Result<Vec<pdfcraft_engine::text_style_bookmarks::TextStyle>> {
    let levels =
        a.get("levels").and_then(Value::as_array).ok_or_else(|| ToolError::InvalidArgs("levels must list a style for each bookmark level".into()))?;
    if levels.is_empty() || levels.len() > MAX_STYLE_LEVELS {
        return Err(ToolError::InvalidArgs(format!("levels must list 1 to {MAX_STYLE_LEVELS} styles")));
    }
    levels
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let bad = |what: &str| ToolError::InvalidArgs(format!("levels[{i}]: {what}"));
            let font =
                v.get("font").and_then(Value::as_str).filter(|f| !f.is_empty()).ok_or_else(|| bad("font must be a font name from text_styles"))?;
            let size =
                v.get("size").and_then(Value::as_f64).filter(|s| s.is_finite() && *s > 0.0).ok_or_else(|| bad("size must be a positive number"))?;
            let flag = |key: &str| match v.get(key) {
                None | Some(Value::Null) => Ok(false),
                Some(Value::Bool(b)) => Ok(*b),
                Some(_) => Err(bad(&format!("{key} must be true or false"))),
            };
            Ok(pdfcraft_engine::text_style_bookmarks::TextStyle { font: font.to_string(), size, bold: flag("bold")?, italic: flag("italic")? })
        })
        .collect()
}

/// The most range styles one `text_edit` call takes.
pub(crate) const MAX_STYLE_RANGES: usize = 1024;

pub(crate) fn parse_style_ranges(value: Option<&Value>) -> Result<Vec<pdfcraft_engine::RangeStyle>> {
    let Some(value) = value else { return Ok(Vec::new()) };
    let values =
        value.as_array().filter(|v| v.len() <= MAX_STYLE_RANGES).ok_or_else(|| Args::wrong("ranges", "an array of at most 1024 style objects"))?;
    values
        .iter()
        .map(|v| {
            let a = Args(v);
            let bounds = a
                .get("range")
                .and_then(Value::as_array)
                .filter(|v| v.len() == 2)
                .ok_or_else(|| Args::wrong("range", "[start,end] UTF-8 byte offsets"))?;
            let start = bounds
                .first()
                .and_then(Value::as_u64)
                .and_then(|n| usize::try_from(n).ok())
                .ok_or_else(|| Args::wrong("range", "nonnegative byte offsets"))?;
            let end = bounds
                .get(1)
                .and_then(Value::as_u64)
                .and_then(|n| usize::try_from(n).ok())
                .ok_or_else(|| Args::wrong("range", "nonnegative byte offsets"))?;
            let family = a
                .opt_str("font")?
                .map(|f| match f {
                    "helvetica" => Ok(pdfcraft_engine::FontFamily::Helvetica),
                    "times" => Ok(pdfcraft_engine::FontFamily::Times),
                    "courier" => Ok(pdfcraft_engine::FontFamily::Courier),
                    _ => Err(Args::wrong("font", "helvetica, times or courier")),
                })
                .transpose()?;
            let (bold, italic) = (a.opt_bool("bold")?, a.opt_bool("italic")?);
            // With a family, unset flags mean regular; without one they keep the source's (#7275).
            let family = family.map(|f| (f, bold.unwrap_or(false), italic.unwrap_or(false)));
            Ok(pdfcraft_engine::RangeStyle {
                range: start..end,
                family,
                bold: if family.is_none() { bold } else { None },
                italic: if family.is_none() { italic } else { None },
                resource: a.opt_str("font_resource")?.map(str::to_owned),
                size: a.opt_num("size")?,
                color: a.opt_str("color")?.map(comments::parse_color).transpose()?,
                underline: a.opt_bool("underline")?,
                char_spacing: a.opt_num("char_spacing")?,
                scale: a.opt_num("scale")?,
                rise: a.opt_num("rise")?,
            })
        })
        .collect()
}

/// Typed access to validated arguments.
pub(crate) struct Args<'a>(pub(crate) &'a Value);

impl Args<'_> {
    pub(crate) fn get(&self, key: &str) -> Option<&Value> {
        self.0.get(key).filter(|v| !v.is_null())
    }
    pub(crate) fn missing(key: &str) -> ToolError {
        ToolError::InvalidArgs(format!("missing argument {key}"))
    }
    pub(crate) fn wrong(key: &str, what: &str) -> ToolError {
        ToolError::InvalidArgs(format!("{key} must be {what}"))
    }
    pub(crate) fn str(&self, key: &str) -> Result<&str> {
        self.opt_str(key)?.ok_or_else(|| Self::missing(key))
    }
    pub(crate) fn opt_str(&self, key: &str) -> Result<Option<&str>> {
        self.get(key).map(|v| v.as_str().ok_or_else(|| Self::wrong(key, "a string"))).transpose()
    }
    pub(crate) fn int(&self, key: &str) -> Result<i64> {
        self.opt_int(key)?.ok_or_else(|| Self::missing(key))
    }
    pub(crate) fn opt_int(&self, key: &str) -> Result<Option<i64>> {
        self.get(key).map(|v| v.as_i64().ok_or_else(|| Self::wrong(key, "an integer"))).transpose()
    }
    pub(crate) fn opt_num(&self, key: &str) -> Result<Option<f64>> {
        self.get(key).map(|v| v.as_f64().filter(|f| f.is_finite()).ok_or_else(|| Self::wrong(key, "a number"))).transpose()
    }
    pub(crate) fn opt_bool(&self, key: &str) -> Result<Option<bool>> {
        self.get(key).map(|v| v.as_bool().ok_or_else(|| Self::wrong(key, "true or false"))).transpose()
    }
    pub(crate) fn ints(&self, key: &str) -> Result<Vec<i64>> {
        self.opt_ints(key)?.ok_or_else(|| Self::missing(key))
    }
    pub(crate) fn opt_ints(&self, key: &str) -> Result<Option<Vec<i64>>> {
        let Some(v) = self.get(key) else { return Ok(None) };
        let arr = v.as_array().ok_or_else(|| Self::wrong(key, "an array of integers"))?;
        arr.iter().map(|x| x.as_i64().ok_or_else(|| Self::wrong(key, "an array of integers"))).collect::<Result<Vec<_>>>().map(Some)
    }
    /// A 1-based bookmark path → 0-based indices.
    pub(crate) fn path(&self, key: &str) -> Result<Vec<usize>> {
        let p = self.opt_path(key)?.ok_or_else(|| Self::missing(key))?;
        if p.is_empty() {
            return Err(ToolError::InvalidArgs(format!("{key} must not be empty")));
        }
        Ok(p)
    }
    pub(crate) fn opt_path(&self, key: &str) -> Result<Option<Vec<usize>>> {
        let Some(v) = self.opt_ints(key)? else { return Ok(None) };
        v.iter().map(|i| if *i >= 1 { Ok(*i as usize - 1) } else { Err(Self::wrong(key, "1-based positions")) }).collect::<Result<Vec<_>>>().map(Some)
    }
    /// Keep the existing single path form, including its depth allowance.
    /// The batch form uses one-based positions at every level as well.
    pub(crate) fn bookmark_style_paths(&self) -> Result<Vec<Vec<usize>>> {
        let paths = match (self.get("path"), self.get("paths")) {
            (Some(_), None) => return Ok(vec![self.path("path")?]),
            (None, Some(paths)) => paths,
            _ => return Err(ToolError::InvalidArgs("give either path or paths".into())),
        };
        let paths = paths
            .as_array()
            .filter(|a| (1..=MAX_STYLE_PATHS).contains(&a.len()))
            .ok_or_else(|| ToolError::InvalidArgs(format!("paths needs 1 to {MAX_STYLE_PATHS} bookmarks")))?;
        let mut selected = std::collections::BTreeSet::new();
        for path in paths {
            let path = path
                .as_array()
                .filter(|a| (1..=MAX_STYLE_DEPTH).contains(&a.len()))
                .ok_or_else(|| ToolError::InvalidArgs(format!("each bookmark path needs 1 to {MAX_STYLE_DEPTH} positions")))?;
            let indices = path
                .iter()
                .map(|v| {
                    v.as_u64()
                        .and_then(|n| usize::try_from(n).ok())
                        .and_then(|n| n.checked_sub(1))
                        .ok_or_else(|| Self::wrong("paths", "arrays of one-based bookmark positions"))
                })
                .collect::<Result<Vec<_>>>()?;
            selected.insert(indices);
        }
        Ok(selected.into_iter().collect())
    }

    /// A bookmark's `left` or `top`: points on the displayed page, `None` when left out, an error
    /// when it is not a number or lies absurdly far off the page.
    pub(crate) fn bookmark_coordinate(&self, key: &str) -> Result<Option<f32>> {
        match self.opt_num(key)? {
            None => Ok(None),
            Some(v) if v.is_finite() && v.abs() <= MAX_BOOKMARK_POSITION => Ok(Some(v as f32)),
            Some(_) => Err(ToolError::InvalidArgs(format!("{key} must be between -{MAX_BOOKMARK_POSITION} and {MAX_BOOKMARK_POSITION} points"))),
        }
    }
    pub(crate) fn strs(&self, key: &str) -> Result<Vec<&str>> {
        let v = self.get(key).ok_or_else(|| Self::missing(key))?;
        let arr = v.as_array().ok_or_else(|| Self::wrong(key, "an array of strings"))?;
        arr.iter().map(|x| x.as_str().ok_or_else(|| Self::wrong(key, "an array of strings"))).collect()
    }
}

/// The name-tree keys of a document's own attachments, leaving out the files attached to pages as comments.
pub(crate) fn document_attachment_keys(doc: &Document) -> Vec<String> {
    doc.info
        .attachments
        .iter()
        .filter_map(|x| match &x.source {
            pdfcraft_render::AttachmentSource::Document { key } => Some(key.clone()),
            pdfcraft_render::AttachmentSource::Annotation { .. } => None,
        })
        .collect()
}

/// Bookmark rows in listing order as JSON: a row holds the rows that follow it on the page at the
/// next level down in `children`, and paths and pages are 1-based.
pub(crate) fn nest_rows(rows: &[pdfcraft_engine::BookmarkRow], pages: &[pdfcraft_render::PageInfo]) -> Vec<Value> {
    // The open rows, outermost first, with their depth and the children gathered so far.
    let mut open: Vec<(usize, Value, Vec<Value>)> = Vec::new();
    let mut roots = Vec::new();
    for row in rows {
        let depth = row.path.len().saturating_sub(1);
        while open.last().is_some_and(|(d, _, _)| *d >= depth) {
            close_row(&mut open, &mut roots);
        }
        let path: Vec<usize> = row.path.iter().map(|p| p.saturating_add(1)).collect();
        let mut fields = json!({ "path": path, "title": row.title, "page": row.page.map(|p| p.saturating_add(1)), "open": row.open });
        // Only what differs from the defaults (black, regular), as the PDF itself stores it.
        if let Some(color) = row.color {
            fields["color"] = json!(color);
        }
        if row.bold {
            fields["bold"] = json!(true);
        }
        if row.italic {
            fields["italic"] = json!(true);
        }
        if let Some(destination) = row.page.and_then(|p| pages.get(p)).and_then(|p| destination(&row.view, p)) {
            fields["destination"] = destination;
        }
        open.push((depth, fields, Vec::new()));
    }
    while !open.is_empty() {
        close_row(&mut open, &mut roots);
    }
    roots
}

/// Where on its page a bookmark or link goes, in points from the top-left of the displayed page
/// like every `rect`: the destination type (`XYZ`, `Fit`, `FitH`, `FitV`, `FitR`) and its
/// position, `null` where the destination leaves it unspecified (`/XYZ null null null` keeps the
/// reader's position and zoom). `None` for a destination without a type.
pub(crate) fn destination(view: &pdfcraft_render::DestView, page: &pdfcraft_render::PageInfo) -> Option<Value> {
    use pdfcraft_render::DestView;
    let points = |left: Option<f32>, top: Option<f32>| {
        let [x, y] = page.dest_fraction(left, top, 0);
        let round = |v: f32| f64::from((v * 100.0).round() / 100.0);
        (x.map(|x| round(x * page.width)), y.map(|y| round(y * page.height)))
    };
    Some(match view {
        DestView::Top => return None,
        DestView::Xyz { left, top, zoom } => {
            let (x, y) = points(*left, *top);
            json!({ "fit": "XYZ", "left": x, "top": y, "zoom": zoom.map(f64::from) })
        }
        DestView::Fit => json!({ "fit": "Fit" }),
        DestView::FitH { top } => {
            let (x, y) = points(None, *top);
            json!({ "fit": "FitH", "left": x, "top": y })
        }
        DestView::FitV { left } => {
            let (x, y) = points(*left, None);
            json!({ "fit": "FitV", "left": x, "top": y })
        }
        DestView::FitR { rect } => json!({ "fit": "FitR", "rect": comments::rect_to_view(page, *rect) }),
    })
}

/// Closes the innermost open row: it joins the row above it as a child, or the top level.
fn close_row(open: &mut Vec<(usize, Value, Vec<Value>)>, roots: &mut Vec<Value>) {
    if let Some((_, mut fields, children)) = open.pop() {
        fields["children"] = Value::Array(children);
        match open.last_mut() {
            Some((_, _, siblings)) => siblings.push(fields),
            None => roots.push(fields),
        }
    }
}

pub(crate) fn one_based(pages: &[i64]) -> Result<Vec<usize>> {
    pages
        .iter()
        .map(|p| if *p >= 1 { Ok(*p as usize - 1) } else { Err(ToolError::InvalidArgs(format!("page numbers start at 1 (got {p})"))) })
        .collect()
}

/// The document's security as the next save writes it (never includes passwords).
pub(crate) fn security(d: &Document) -> Value {
    match d.security_summary() {
        None => json!({ "protected": false }),
        Some(s) => {
            let p = s.permissions;
            json!({
                "protected": true,
                "method": s.method,
                "pending": s.pending,
                "printing": if !p.print() { "none" } else if p.print_high_quality() { "high" } else { "low" },
                "modify": p.modify(), "assemble": p.assemble(), "extract_pages": p.extract_pages(), "copy": p.copy(), "annotate": p.annotate(),
                "fill_forms": p.fill_forms(), "accessibility": p.extract_for_accessibility(),
            })
        }
    }
}

/// What every tool that changes a document returns.
pub(crate) fn summary(d: &Document) -> Value {
    json!({
        "doc": d.id.0,
        "name": d.name,
        "path": d.path,
        "pages": d.info.pages.len(),
        "dirty": d.dirty,
        "editable": d.read_only_reason.is_none(),
        "read_only_reason": d.read_only_reason,
        "encrypted": d.info.encrypted,
        "undo": d.can_undo(),
        "redo": d.can_redo(),
    })
}

/// What `doc_info` returns for an open document: its metadata, security, pages, bookmarks,
/// comments, fields, links, layers, transitions, attachments, fonts, warnings and repairs.
/// `box_pages` (0-based) are the pages whose five boxes are listed.
pub(crate) fn info(d: &Document, box_pages: &BTreeSet<usize>) -> Value {
    let i = &d.info;
    let page1 = |p: usize| p + 1;
    let mut security = security(d);
    if let Some(s) = d.security_summary() {
        security["opened_as_owner"] = json!(s.owner);
    }
    json!({
        "document": summary(d),
        "pdf_version": i.pdf_version,
        "file_size": i.file_size,
        "title": i.title, "author": i.author, "subject": i.subject, "keywords": i.keywords,
        // Custom document properties (Document Properties ▸ Custom): /Info entries beyond the
        // ones the spec names, set and cleared with doc_set_info.
        "custom": i.custom.iter().map(|(name, value)| json!({ "name": name, "value": value })).collect::<Vec<_>>(),
        "creator": i.creator, "producer": i.producer,
        "tagged": i.tagged,
        "has_javascript": i.has_javascript,
        // Where the document opens (/OpenAction, named destinations resolved): 1-based page and
        // destination, null without one.
        "open_destination": i.open_dest.as_ref().map(|(p, view)| json!({ "page": page1(*p), "destination": i.pages.get(*p).and_then(|pg| destination(view, pg)) })),
        // XFA forms: "static" (the PDF's own fields work; the XFA data is ignored) or "dynamic"
        // (laid out from the template by PdfCraft, see xfa_layout; placeholder pages when that failed).
        "xfa": i.xfa.map(|x| match x { pdfcraft_render::Xfa::Static => "static", pdfcraft_render::Xfa::Dynamic => "dynamic" }),
        "xfa_layout": d.xfa.as_ref().map(|x| json!({ "pages": x.pages, "fields": x.fields, "warnings": x.warnings })),
        // A script of the form ran too long and was abandoned: its scripts no longer run in this
        // document (calculations, buttons) until it is opened again.
        "xfa_scripts_off": d.xfa_scripts_off(),
        // What was rewritten from, or could not be written to, the XFA data.
        "xfa_warnings": d.xfa_warnings,
        "security": security,
        "pages": pages(d, box_pages),
        "outline": outline(i, &i.outline),
        "outline_more": i.outline_more,
        // Rectangles use the tools' convention (top-left of the displayed page, like
        // comment_list and link_list), not raw PDF user space, so they can be fed back to
        // geometry-taking tools (#129).
        "annotations": i.annotations.iter().map(|a| json!({
            "page": page1(a.page), "type": a.subtype, "author": a.author, "contents": a.contents,
            "modified": a.modified, "name": a.name, "in_reply_to": a.in_reply_to,
            "rect": view_rect(i, a.page, a.shown_rect(i.pages.get(a.page).map_or(0, |p| p.rotation))),
        })).collect::<Vec<_>>(),
        "fields": i.fields.iter().map(|f| json!({
            "name": f.name, "kind": format!("{:?}", f.kind), "value": f.value, "page": f.page.map(page1),
            "tooltip": f.tooltip, "has_actions": f.has_actions,
        })).collect::<Vec<_>>(),
        "links": i.links.iter().map(|l| json!({
            "page": page1(l.page), "rect": view_rect(i, l.page, l.rect),
            "target": link_target(i, &l.target),
            // The actions its /Next entries chain after it (ISO 32000-2 §12.6.2), in order.
            "next": l.next.iter().map(|t| link_target(i, t)).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
        "layers": i.layers.iter().map(|l| json!({ "name": l.name, "visible": l.visible, "initial": l.initial })).collect::<Vec<_>>(),
        // The Layers panel's rows, the default configuration's /Order (ISO 32000-2 Table 99): a
        // layer by its 1-based position in `layers`, or a label; `depth` 0 at the top.
        "layer_order": i.layer_order.iter().map(|r| match &r.item {
            pdfcraft_render::LayerItem::Layer(n) => json!({ "depth": r.depth, "layer": n.saturating_add(1), "name": i.layers.get(*n).map(|l| l.name.as_str()) }),
            pdfcraft_render::LayerItem::Label(s) => json!({ "depth": r.depth, "label": s }),
        }).collect::<Vec<_>>(),
        // Full-screen presentation settings a page carries (ISO 32000-2 §12.4.4): only pages with
        // a `/Trans` or `/Dur` appear; `style` is null for a display time alone.
        "transitions": i.transitions.iter().map(|t| json!({
            "page": page1(t.page), "style": t.style.map(pdfcraft_render::TransitionStyle::name), "duration": t.duration,
            "horizontal": t.horizontal, "inward": t.inward, "direction": t.direction, "scale": t.scale, "opaque": t.opaque,
            "display": t.display,
        })).collect::<Vec<_>>(),
        "attachments": i.attachments.iter().map(|a| json!({ "name": a.name, "key": match &a.source { pdfcraft_render::AttachmentSource::Document { key } => Some(key), pdfcraft_render::AttachmentSource::Annotation { .. } => None }, "description": a.description, "size": a.size, "declared_size": a.declared_size })).collect::<Vec<_>>(),
        // A PDF portfolio (`/Collection`, ISO 32000-2 §7.11.6): its pages are a cover sheet and its
        // documents are `attachments`; `initial` names the one presented first, null for the cover.
        "portfolio": i.portfolio.as_ref().map(|p| json!({
            "initial": p.initial.and_then(|n| i.attachments.get(n)).map(|a| &a.name), "view": p.view.name(),
        })),
        // `substitute` names the face standing in for a program the document does not embed, and
        // `substitution` says why. Both are null for an embedded font: nothing stands in. A null
        // `substitute` with a non-null `substitution` means no face was available at all, so
        // nothing is drawn for that font -- which is the answer to "why is my text missing?".
        "fonts": i.fonts.iter().map(|f| json!({
            "name": f.name, "kind": f.kind, "embedded": f.embedded, "subset": f.subset, "encoding": f.encoding,
            "substitute": f.substitute, "substitution": f.substitution,
        })).collect::<Vec<_>>(),
        "warnings": i.warnings,
        "repairs": d.repair_log(),
        // Objects that could not be read (each reads as null): nothing was repaired, what they held is
        // lost. Last, so it includes what reading the fields above failed on.
        "unreadable_objects": d.unreadable_objects(),
    })
}

/// `doc_info`'s `pages`. Only the pages in `box_pages` (0-based) carry their five page boxes
/// (ISO 32000-2 §14.11.2), so the reply stays small on a long document. Effective values: a
/// missing box is its parent's, and each is normalized and clipped to the media box as the
/// renderer reads it. `boxes` is in the tools' convention (points from the top-left of the
/// displayed page, after `/Rotate`), so a rect given to page_set_box reads back unchanged: the
/// crop box is the displayed page, [0, 0, width, height], and the media box can reach past it,
/// so its coordinates may be negative. `boxes_user` is the same five boxes in PDF user space
/// ([x0, y0, x1, y1], y up, unrotated), for prepress checks. Both null when the document can't
/// be read for editing.
fn pages(d: &Document, box_pages: &BTreeSet<usize>) -> Vec<Value> {
    let i = &d.info;
    let boxes = if box_pages.is_empty() { Vec::new() } else { d.page_boxes() };
    let named = |f: &dyn Fn([f64; 4]) -> Value, b: &[[f64; 4]; 5]| json!({ "media": f(b[0]), "crop": f(b[1]), "bleed": f(b[2]), "trim": f(b[3]), "art": f(b[4]) });
    i.pages
        .iter()
        .enumerate()
        .map(|(n, p)| {
            let mut page = json!({ "page": n + 1, "label": p.label, "width": p.width, "height": p.height, "rotation": p.rotation });
            if box_pages.contains(&n) {
                let b = boxes.get(n);
                page["boxes"] = json!(b.map(|b| named(&|r| json!(view_rect(i, n, r.map(|v| v as f32))), b)));
                page["boxes_user"] = json!(b.map(|b| named(&|r| json!(r), b)));
            }
            page
        })
        .collect()
}

/// A user-space rectangle on 0-based `page` in displayed-page coordinates (points from the
/// top-left of the page as displayed, y down, after `/Rotate`), the way every tool reports
/// rectangles; unchanged when the page is unknown (a malformed annotation that points at no page).
/// Public so `pdfcraft-cli` reports the same rectangles as the tools.
pub fn view_rect(i: &pdfcraft_render::DocInfo, page: usize, rect: [f32; 4]) -> [f32; 4] {
    i.pages.get(page).map_or(rect, |p| comments::rect_to_view(p, rect))
}

/// Bookmarks with the page each goes to, or the action it runs instead (as a link's `target`).
fn outline(i: &pdfcraft_render::DocInfo, items: &[pdfcraft_render::OutlineItem]) -> Value {
    Value::Array(
        items
            .iter()
            .map(|o| {
                json!({
                    "title": o.title, "page": o.page.map(|p| p + 1),
                    "action": o.action.as_ref().map(|a| link_target(i, a)), "children": outline(i, &o.children),
                })
            })
            .collect(),
    )
}

/// Where a link goes, or what a bookmark's action does: a 1-based page, a web address, layer
/// changes, another PDF, a named, hide or reset-form action, or the name of an action that isn't
/// run.
fn link_target(i: &pdfcraft_render::DocInfo, target: &pdfcraft_render::LinkTarget) -> Value {
    // A remote page number is the file's, however large.
    let page1 = |p: usize| p.saturating_add(1);
    match target {
        pdfcraft_render::LinkTarget::Page(p, _) => json!({ "page": page1(*p) }),
        pdfcraft_render::LinkTarget::Uri(u) => json!({ "uri": u }),
        pdfcraft_render::LinkTarget::SetLayers { changes, preserve_rb } => json!({
            "layers": changes.iter().map(|(op, ocg)| json!({
                "layer": i.layers.iter().find(|l| l.id == *ocg).map(|l| l.name.as_str()),
                "state": match op {
                    pdfcraft_render::LayerOp::On => "on",
                    pdfcraft_render::LayerOp::Off => "off",
                    pdfcraft_render::LayerOp::Toggle => "toggle",
                },
            })).collect::<Vec<_>>(),
            "preserve_rb": preserve_rb,
        }),
        pdfcraft_render::LinkTarget::JavaScript(script) => json!({ "javascript": script }),
        pdfcraft_render::LinkTarget::RemoteGoTo { launch, file, destination, new_window } => json!({
            "action": if *launch { "Launch" } else { "GoToR" },
            "remote_document": file,
            "destination": match destination {
                pdfcraft_render::RemoteDestination::Default => json!({ "kind": "default" }),
                pdfcraft_render::RemoteDestination::Page { page, view } => json!({ "kind": "page", "page": page1(*page), "view": format!("{view:?}") }),
                pdfcraft_render::RemoteDestination::Named(name) => json!({ "kind": "named", "name": name }),
            },
            "new_window": new_window,
        }),
        pdfcraft_render::LinkTarget::EmbeddedGoTo { source, destination, new_window } => json!({
            "action": "GoToE",
            "embedded_file": match source {
                pdfcraft_render::AttachmentSource::Document { key } => json!({ "name": key }),
                pdfcraft_render::AttachmentSource::Annotation { page, index } => json!({ "page": page1(*page), "annotation": index.saturating_add(1) }),
            },
            "destination": match destination {
                pdfcraft_render::RemoteDestination::Default => json!({ "kind": "default" }),
                pdfcraft_render::RemoteDestination::Page { page, view } => json!({ "kind": "page", "page": page1(*page), "view": format!("{view:?}") }),
                pdfcraft_render::RemoteDestination::Named(name) => json!({ "kind": "named", "name": name }),
            },
            "new_window": new_window,
        }),
        pdfcraft_render::LinkTarget::Other(o) => json!({ "other": o }),
        // `menu`, as `form_fields` spells a button's named action (`link_list`'s `named` is a flag).
        pdfcraft_render::LinkTarget::Named(n) => json!({ "menu": n }),
        pdfcraft_render::LinkTarget::Hide { fields, hide } => json!({ if *hide { "hide" } else { "show" }: fields }),
        pdfcraft_render::LinkTarget::ResetForm { fields, exclude } => json!({ "reset_form": fields, "exclude": exclude }),
    }
}
