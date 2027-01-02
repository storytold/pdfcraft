//! Read-only script access to a page's link annotations.
use crate::host::{arg, error, host, s};
use crate::{Attribute, Context, JsArray, JsResult, JsValue, ObjectInitializer, js_string};

/// Limit the link snapshot objects a single invocation can allocate through this API.
const MAX_LINK_OBJECTS: usize = 16_384;

fn query_rect(value: &JsValue, ctx: &mut Context) -> JsResult<Option<[f64; 4]>> {
    if value.is_undefined() {
        return Ok(None);
    }
    let array = value.as_object().ok_or_else(|| error("getLinks needs a four-coordinate rectangle"))?;
    let array = JsArray::from_object(array.clone())?;
    if array.length(ctx)? != 4 {
        return Err(error("getLinks needs a four-coordinate rectangle"));
    }
    let mut rect = [0.0; 4];
    for (i, coordinate) in rect.iter_mut().enumerate() {
        let value = array.get(i as u32, ctx)?;
        if !value.is_number() {
            return Err(error("getLinks rectangle coordinates must be finite numbers"));
        }
        *coordinate = value.to_number(ctx)?;
        if !coordinate.is_finite() {
            return Err(error("getLinks rectangle coordinates must be finite numbers"));
        }
    }
    let [a, b, c, d] = rect;
    Ok(Some([a.min(c), b.max(d), a.max(c), b.min(d)]))
}

/// `getLinks(page, rect)`: read links whose rotated rectangle intersects the requested area.
pub(crate) fn get_links(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let page = arg(args, 0);
    if !page.is_number() {
        return Err(error("getLinks page must be a non-negative in-range integer"));
    }
    let page = page.to_number(ctx)?;
    if !page.is_finite() || page < 0.0 || page.fract() != 0.0 || page >= usize::MAX as f64 {
        return Err(error("getLinks page must be a non-negative in-range integer"));
    }
    let page = page as usize;
    let query = query_rect(&arg(args, 1), ctx)?;
    let selected = {
        let mut h = host(ctx)?.borrow_mut();
        if page >= h.doc.num_pages {
            return Err(error("getLinks page is outside the document"));
        }
        if let Some(message) = &h.doc.link_error {
            return Err(error(message.clone()));
        }
        let crop = h.doc.page_boxes.get(page).map(|p| p[1]);
        let rotation = h.doc.page_rotations.get(page).copied().unwrap_or(0);
        let mut selected = Vec::new();
        for link in h.doc.links.iter().filter(|link| link.page == page) {
            let crop = crop.ok_or_else(|| error("getLinks page geometry is unavailable"))?;
            let rect = crate::rotate_rect(link.rect, crop, rotation);
            if !rect.iter().all(|v| v.is_finite()) {
                continue;
            }
            if query.is_none_or(|q| rect[0] <= q[2] && rect[2] >= q[0] && rect[1] >= q[3] && rect[3] <= q[1]) {
                selected.push((*link, rect));
            }
        }
        let objects = h.link_objects.saturating_add(selected.len());
        if objects > MAX_LINK_OBJECTS {
            return Err(error("too many link objects requested in this script"));
        }
        h.link_objects = objects;
        selected
    };
    let mut result = Vec::with_capacity(selected.len());
    for (link, rect) in selected {
        let rect = JsArray::from_iter(rect.into_iter().map(JsValue::from), ctx);
        let color = JsArray::from_iter(std::iter::once(s("RGB")).chain(link.border_color.into_iter().map(JsValue::from)), ctx);
        let object = ObjectInitializer::new(ctx)
            .property(js_string!("rect"), rect, Attribute::READONLY)
            .property(js_string!("borderColor"), color, Attribute::READONLY)
            .property(js_string!("borderWidth"), JsValue::from(link.border_width), Attribute::READONLY)
            .property(js_string!("highlightMode"), s(link.highlight_mode), Attribute::READONLY)
            .build();
        result.push(JsValue::from(object));
    }
    Ok(JsArray::from_iter(result, ctx).into())
}
