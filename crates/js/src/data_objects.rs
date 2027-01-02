//! Read-only Data objects for a document's embedded files. No attachment contents enter the realm.

use super::host::host;
use super::{Attribute, Context, DataObjectInfo, JsArray, JsDate, JsResult, JsValue, ObjectInitializer, arg, error, js_string, s, text};

fn snapshot(ctx: &mut Context) -> JsResult<std::sync::Arc<[DataObjectInfo]>> {
    let host = host(ctx)?.borrow();
    if host.doc.data_objects_refused {
        return Err(error("the document's embedded-file metadata exceeds the script limit"));
    }
    Ok(host.doc.data_objects.clone())
}

fn date(value: Option<i64>, ctx: &mut Context) -> JsResult<JsValue> {
    let Some(seconds) = value else { return Ok(JsValue::null()) };
    let date = JsDate::new(ctx);
    date.set_time(seconds as f64 * 1000.0, ctx)?;
    Ok(date.into())
}

fn object(data: &DataObjectInfo, ctx: &mut Context) -> JsResult<JsValue> {
    let creation = date(data.creation_date, ctx)?;
    let modified = date(data.mod_date, ctx)?;
    let size = data.size.map_or_else(JsValue::null, |size| JsValue::from(size as f64));
    let description = data.description.as_deref().map_or_else(JsValue::null, s);
    let mime = data.mime_type.as_deref().map_or_else(JsValue::null, s);
    let attr = Attribute::ENUMERABLE;
    Ok(ObjectInitializer::new(ctx)
        .property(js_string!("name"), s(&data.name), attr)
        .property(js_string!("path"), s(&data.path), attr)
        .property(js_string!("size"), size, attr)
        .property(js_string!("description"), description, attr)
        .property(js_string!("MIMEType"), mime, attr)
        .property(js_string!("creationDate"), creation, attr)
        .property(js_string!("modDate"), modified, attr)
        .build()
        .into())
}

pub(crate) fn all(_: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    list(&snapshot(ctx)?, ctx)
}

pub(crate) fn list(items: &[DataObjectInfo], ctx: &mut Context) -> JsResult<JsValue> {
    if items.is_empty() {
        return Ok(JsValue::null());
    }
    let values = items.iter().map(|data| object(data, ctx)).collect::<JsResult<Vec<_>>>()?;
    Ok(JsArray::from_iter(values, ctx).into())
}

pub(crate) fn get(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let first = arg(args, 0);
    let name = match first.as_object().filter(|o| !o.is_array() && !o.is_callable()) {
        Some(named) => text(&named.get(js_string!("cName"), ctx)?, ctx)?,
        None => text(&first, ctx)?,
    };
    if name.is_empty() {
        return Ok(JsValue::null());
    }
    let items = snapshot(ctx)?;
    match items.iter().find(|data| data.name == name) {
        Some(data) => object(data, ctx),
        None => Ok(JsValue::null()),
    }
}
