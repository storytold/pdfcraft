//! Document-bound icon handles. Only object identities minted by this host are accepted.
use crate::host::{FieldKey, arg, error, host, read, write};
use crate::{Attribute, Context, JsObject, JsResult, JsValue, ObjectInitializer};

/// Accept omitted/normal face zero only; reject unsupported icon states before touching a field.
fn normal_face(args: &[JsValue], index: usize, c: &mut Context) -> JsResult<()> {
    if let Some(face) = args.get(index)
        && !face.is_undefined()
        && face.to_number(c)? != 0.0
    {
        return Err(error("only normal icon face 0 is supported"));
    }
    Ok(())
}
/// Return a context-minted normal-icon handle, reusing object identity and enforcing the handle limit.
pub(crate) fn get(_: &JsValue, args: &[JsValue], name: &FieldKey, c: &mut Context) -> JsResult<JsValue> {
    normal_face(args, 0, c)?;
    let f = read(c, name)?;
    if f.kind != crate::FieldType::Button {
        return Err(error("icons require a push button"));
    }
    let Some(id) = f.icon else { return Ok(JsValue::null()) };
    handle(c, id, None)
}

/// Two names may share one form. Preserve both identities and the anonymous widget handle.
fn handle(c: &mut Context, id: u64, name: Option<&str>) -> JsResult<JsValue> {
    let key = (id, name.map(str::to_owned));
    if let Some(obj) = host(c)?.borrow().icons.get(&key) {
        return Ok(obj.clone().into());
    }
    if host(c)?.borrow().icons.len() >= 4096 {
        return Err(error("too many icon handles"));
    }
    let label = name.map_or_else(JsValue::null, crate::host::s);
    let obj = ObjectInitializer::new(c).property(crate::js_string!("name"), label, Attribute::READONLY).build();
    host(c)?.borrow_mut().icons.insert(key, obj.clone());
    Ok(obj.into())
}

pub(crate) fn named(_: &JsValue, args: &[JsValue], c: &mut Context) -> JsResult<JsValue> {
    let name = crate::host::text(&arg(args, 0), c)?;
    let id = host(c)?.borrow().doc.named_icons.get(&name).copied();
    match id {
        Some(id) => handle(c, id, Some(&name)),
        None => Ok(JsValue::null()),
    }
}

pub(crate) fn list(_: &JsValue, _: &[JsValue], c: &mut Context) -> JsResult<JsValue> {
    let icons = host(c)?.borrow().doc.named_icons.clone();
    if icons.is_empty() {
        return Ok(JsValue::null());
    }
    let values = icons.iter().map(|(name, &id)| handle(c, id, Some(name))).collect::<JsResult<Vec<_>>>()?;
    Ok(crate::JsArray::from_iter(values, c).into())
}

/// Stage a normal-icon copy/clear only for a handle minted in this context, refusing forged objects.
pub(crate) fn set(_: &JsValue, args: &[JsValue], name: &FieldKey, c: &mut Context) -> JsResult<JsValue> {
    normal_face(args, 1, c)?;
    if read(c, name)?.kind != crate::FieldType::Button {
        return Err(error("icons require a push button"));
    }
    let value = arg(args, 0);
    let id = if value.is_null() {
        None
    } else {
        let object = value.as_object().ok_or_else(|| error("buttonSetIcon requires an icon from this document"))?;
        Some(
            host(c)?
                .borrow()
                .icons
                .iter()
                .find(|(_, o)| JsObject::equals(o, &object))
                .map(|((id, _), _)| *id)
                .ok_or_else(|| error("buttonSetIcon requires an icon from this document"))?,
        )
    };
    write(c, name, |f| {
        f.icon = id;
        f.icon_written = true;
    })?;
    Ok(JsValue::undefined())
}
