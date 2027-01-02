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

/// A scale assignment applies to every widget, even when the first already has this mode.
pub(crate) fn set_scale<const HOW: bool>(_: &JsValue, args: &[JsValue], name: &FieldKey, c: &mut Context) -> JsResult<JsValue> {
    if read(c, name)?.kind != crate::FieldType::Button {
        return Err(error("icon scaling requires a push button"));
    }
    if host(c)?.borrow().event_name == "Format" {
        return Err(error("icon scaling is not available in a Format event"));
    }
    let mode = arg(args, 0).to_number(c)?;
    let max = if HOW { 1.0 } else { 3.0 };
    if mode.fract() != 0.0 || !(0.0..=max).contains(&mode) {
        return Err(error(if HOW { "invalid buttonScaleHow" } else { "invalid buttonScaleWhen" }));
    }
    write(c, name, |f| {
        if HOW {
            f.button_scale_how = mode as u8;
            f.scale_how_mixed = false;
        } else {
            f.button_scale_when = mode as u8;
            f.scale_when_mixed = false;
        }
    })?;
    Ok(JsValue::undefined())
}
