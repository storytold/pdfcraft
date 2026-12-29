//! Document-bound icon handles. Only object identities minted by this host are accepted.
use crate::host::{FieldKey, arg, error, host, read, write};
use crate::{Attribute, Context, JsObject, JsResult, JsValue, ObjectInitializer};

/// Queue a document icon edit by its name-tree key. The engine removes the names together.
pub(crate) fn remove_icon(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    {
        let mut h = host(ctx)?.borrow_mut();
        if !h.allow_icon_removal || h.calculate_depth != 0 {
            h.print("removeIcon is available only to a button or the console".into());
            return Ok(JsValue::undefined());
        }
    }
    let arg = arg(args, 0);
    let name = match arg.as_object() {
        Some(o) => o.get(crate::js_string!("cName"), ctx)?,
        None => arg,
    };
    // Never truncate the name of an icon to delete.
    let invalid = || error("removeIcon needs a nonempty string cName of at most 4096 code units");
    let key = name.as_string().filter(|s| !s.is_empty() && s.len() <= 4096).ok_or_else(invalid)?.to_std_string().map_err(|_| invalid())?;
    let mut h = host(ctx)?.borrow_mut();
    if h.removed_icons.len() >= 16 && !h.removed_icons.contains(&key) {
        return Err(error("removeIcon can remove at most 16 icons in one run"));
    }
    h.removed_icons.insert(key);
    Ok(JsValue::undefined())
}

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
    if let Some((obj, _)) = host(c)?.borrow().icons.iter().find(|(_, i)| *i == id) {
        return Ok(obj.clone().into());
    }
    if host(c)?.borrow().icons.len() >= 4096 {
        return Err(error("too many icon handles"));
    }
    let obj = ObjectInitializer::new(c).property(crate::js_string!("name"), JsValue::null(), Attribute::READONLY).build();
    host(c)?.borrow_mut().icons.push((obj.clone(), id));
    Ok(obj.into())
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
                .find(|(o, _)| JsObject::equals(o, &object))
                .map(|(_, i)| *i)
                .ok_or_else(|| error("buttonSetIcon requires an icon from this document"))?,
        )
    };
    write(c, name, |f| {
        f.icon = id;
        f.icon_written = true;
    })?;
    Ok(JsValue::undefined())
}
