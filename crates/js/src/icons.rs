//! Push button icon alignment and document-bound handles. Only identities minted by this host are accepted.
use crate::host::{FieldKey, arg, error, function, host, kind_of, read, write};
use crate::{Attribute, Context, JsFunction, JsObject, JsResult, JsValue, NativeFunction, ObjectInitializer};

/// Expose a button's horizontal or vertical alignment as a whole percentage.
pub(crate) fn alignment(ctx: &mut Context, name: &FieldKey, axis: usize) -> (JsFunction, JsFunction) {
    fn get(_: &JsValue, _: &[JsValue], (name, axis): &(FieldKey, usize), c: &mut Context) -> JsResult<JsValue> {
        let f = read(c, name)?;
        if f.kind != crate::FieldType::Button {
            // Enumerating a field (including JSON.stringify) also reads these accessors.
            return Ok(JsValue::undefined());
        }
        Ok((f.button_alignment[*axis] * 100.0).round().into())
    }
    fn set(_: &JsValue, args: &[JsValue], (name, axis): &(FieldKey, usize), c: &mut Context) -> JsResult<JsValue> {
        if kind_of(c, name)? != crate::FieldType::Button {
            return Err(error("icon alignment requires a push button"));
        }
        let percent = arg(args, 0).to_number(c)?;
        if !(0.0..=100.0).contains(&percent) || percent.fract() != 0.0 {
            return Err(error("icon alignment must be an integer from 0 to 100"));
        }
        if host(c)?.borrow().event_name == "Format" {
            return Err(error("icon alignment cannot be changed in a Format event"));
        }
        write(c, name, |f| {
            f.button_alignment[*axis] = percent / 100.0;
            f.button_alignment_mixed[*axis] = false;
        })?;
        Ok(JsValue::undefined())
    }
    (
        function(ctx, NativeFunction::from_copy_closure_with_captures(get, (name.clone(), axis))),
        function(ctx, NativeFunction::from_copy_closure_with_captures(set, (name.clone(), axis))),
    )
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
