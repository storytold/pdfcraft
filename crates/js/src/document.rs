use super::host::{
    FieldKey, arg, charge, colour, error, function, host, kind_of, read, s, strings, text, text_bytes, text_line, value_for, value_of, write,
    write_value,
};
use super::model::{DISPLAY_HIDDEN, DISPLAY_VISIBLE, FieldState, FieldType, Request};
use super::{Attribute, Context, JsArray, JsObject, JsResult, JsString, JsValue, NativeFunction, ObjectInitializer, js_string};

macro_rules! getter {
    ($ctx:expr, $name:expr, |$f:ident, $c:ident| $body:expr) => {{
        fn get(_: &JsValue, _: &[JsValue], name: &FieldKey, $c: &mut Context) -> JsResult<JsValue> {
            let $f = read($c, name)?;
            Ok($body)
        }
        function($ctx, NativeFunction::from_copy_closure_with_captures(get, $name.clone()))
    }};
}

/// Resolve public name lookups to their first matching object, preserving ordinary getField behavior.
pub(crate) fn field_object(ctx: &mut Context, name: &str) -> JsObject {
    let id = host(ctx).ok().and_then(|h| h.borrow().fields.iter().find(|f| f.name == name).and_then(|f| f.object_id));
    field_object_by_id(ctx, name, id)
}
/// Cache by object identity as well as name so duplicate-named targets remain distinct.
pub(crate) fn field_object_by_id(ctx: &mut Context, name: &str, id: Option<u64>) -> JsObject {
    let token = host(ctx)
        .ok()
        .and_then(|h| h.borrow().fields.iter().find(|f| f.object_id == id && (id.is_some() || f.name == name)).map(|f| f.instance_id))
        .unwrap_or(0);
    let key = crate::host::field_cache_key(name, id, token);
    if let Some(object) = host(ctx).ok().and_then(|h| h.borrow().objects.get(&key).cloned()) {
        return object;
    }
    let object = field_object_new(ctx, name, id, token);
    if let Ok(h) = host(ctx)
        && h.borrow().field_keys.contains(&key)
    {
        h.borrow_mut().objects.insert(key, object.clone());
    }
    object
}
/// Construct live accessors whose identity survives host snapshot refreshes.
fn field_object_new(ctx: &mut Context, name: &str, id: Option<u64>, token: u64) -> JsObject {
    let n = (JsString::from(name), id, token);
    let value_get = getter!(ctx, n, |f, c| value_of(&f, c));
    let value_set = {
        fn set(_: &JsValue, args: &[JsValue], name: &FieldKey, c: &mut Context) -> JsResult<JsValue> {
            let vals = value_for(kind_of(c, name)?, strings(&arg(args, 0), c)?);
            charge(c, name, |f| text_bytes(&f.value), text_bytes(&vals))?;
            write_value(c, name, vals)?;
            Ok(JsValue::undefined())
        }
        function(ctx, NativeFunction::from_copy_closure_with_captures(set, n.clone()))
    };
    let as_string = getter!(ctx, n, |f, _c| s(&match f.kind {
        FieldType::CheckBox | FieldType::RadioButton => f.value.first().cloned().unwrap_or_else(|| "Off".into()),
        _ => f.value.join(","),
    }));
    let default = getter!(ctx, n, |f, _c| s(&f.default.first().cloned().unwrap_or_default()));
    let kind = getter!(ctx, n, |f, _c| s(f.kind.name()));
    let fname = getter!(ctx, n, |f, _c| s(&f.name));
    let readonly_get = getter!(ctx, n, |f, _c| JsValue::from(f.readonly));
    let readonly_set = {
        fn set(_: &JsValue, args: &[JsValue], name: &FieldKey, c: &mut Context) -> JsResult<JsValue> {
            let on = arg(args, 0).to_boolean();
            write(c, name, |f| f.readonly = on)?;
            Ok(JsValue::undefined())
        }
        function(ctx, NativeFunction::from_copy_closure_with_captures(set, n.clone()))
    };
    let required_get = getter!(ctx, n, |f, _c| JsValue::from(f.required));
    let required_set = {
        fn set(_: &JsValue, args: &[JsValue], name: &FieldKey, c: &mut Context) -> JsResult<JsValue> {
            let on = arg(args, 0).to_boolean();
            write(c, name, |f| f.required = on)?;
            Ok(JsValue::undefined())
        }
        function(ctx, NativeFunction::from_copy_closure_with_captures(set, n.clone()))
    };
    let display_get = getter!(ctx, n, |f, _c| JsValue::from(f.display));
    let display_set = {
        fn set(_: &JsValue, args: &[JsValue], name: &FieldKey, c: &mut Context) -> JsResult<JsValue> {
            let d = arg(args, 0).to_number(c)? as i32;
            write(c, name, |f| f.display = d.clamp(0, 3))?;
            Ok(JsValue::undefined())
        }
        function(ctx, NativeFunction::from_copy_closure_with_captures(set, n.clone()))
    };
    let hidden_get = getter!(ctx, n, |f, _c| JsValue::from(f.display == DISPLAY_HIDDEN));
    let hidden_set = {
        fn set(_: &JsValue, args: &[JsValue], name: &FieldKey, c: &mut Context) -> JsResult<JsValue> {
            let on = arg(args, 0).to_boolean();
            write(c, name, |f| f.display = if on { DISPLAY_HIDDEN } else { DISPLAY_VISIBLE })?;
            Ok(JsValue::undefined())
        }
        function(ctx, NativeFunction::from_copy_closure_with_captures(set, n.clone()))
    };
    let num_items = getter!(ctx, n, |f, _c| JsValue::from(f.options.len() as f64));
    let char_limit = getter!(ctx, n, |f, _c| JsValue::from(f.char_limit.unwrap_or(0) as f64));
    let export_values = getter!(ctx, n, |f, c| {
        let vals: Vec<JsValue> = f.options.iter().map(|o| s(&o.0)).collect();
        JsArray::from_iter(vals, c).into()
    });
    let indices = getter!(ctx, n, |f, c| {
        let idx: Vec<JsValue> = f.options.iter().enumerate().filter(|(_, o)| f.value.contains(&o.0)).map(|(i, _)| JsValue::from(i as f64)).collect();
        if idx.len() == 1 { idx[0].clone() } else { JsArray::from_iter(idx, c).into() }
    });
    let text_color_get = getter!(ctx, n, |f, c| colour(f.text_color.as_deref(), c));
    let text_color_set = {
        fn set(_: &JsValue, args: &[JsValue], name: &FieldKey, c: &mut Context) -> JsResult<JsValue> {
            let v = strings(&arg(args, 0), c)?;
            charge(c, name, |f| f.text_color.as_deref().map_or(0, text_bytes), text_bytes(&v))?;
            write(c, name, |f| f.text_color = Some(v.into()))?;
            Ok(JsValue::undefined())
        }
        function(ctx, NativeFunction::from_copy_closure_with_captures(set, n.clone()))
    };
    let fill_color_get = getter!(ctx, n, |f, c| colour(f.fill_color.as_deref(), c));
    let fill_color_set = {
        fn set(_: &JsValue, args: &[JsValue], name: &FieldKey, c: &mut Context) -> JsResult<JsValue> {
            let v = strings(&arg(args, 0), c)?;
            charge(c, name, |f| f.fill_color.as_deref().map_or(0, text_bytes), text_bytes(&v))?;
            write(c, name, |f| f.fill_color = Some(v.into()))?;
            Ok(JsValue::undefined())
        }
        function(ctx, NativeFunction::from_copy_closure_with_captures(set, n.clone()))
    };
    let text_size_get = getter!(ctx, n, |f, c| JsValue::from(f.text_size));
    let text_size_set = {
        /// Validate a finite text size in 0..=300 points before staging the field appearance change.
        fn set(_: &JsValue, args: &[JsValue], name: &FieldKey, c: &mut Context) -> JsResult<JsValue> {
            let v = arg(args, 0).to_number(c)?;
            if !v.is_finite() || !(0.0..=300.0).contains(&v) {
                return Err(error("textSize must be between 0 and 300"));
            }
            write(c, name, |f| f.text_size = v)?;
            Ok(JsValue::undefined())
        }
        function(ctx, NativeFunction::from_copy_closure_with_captures(set, n.clone()))
    };
    let line_width_get = getter!(ctx, n, |f, c| JsValue::from(f.line_width));
    let line_width_set = {
        /// Validate a finite border width in 0..=12 points before staging the appearance change.
        fn set(_: &JsValue, args: &[JsValue], name: &FieldKey, c: &mut Context) -> JsResult<JsValue> {
            let v = arg(args, 0).to_number(c)?;
            if !v.is_finite() || !(0.0..=12.0).contains(&v) {
                return Err(error("lineWidth must be between 0 and 12"));
            }
            write(c, name, |f| f.line_width = v)?;
            Ok(JsValue::undefined())
        }
        function(ctx, NativeFunction::from_copy_closure_with_captures(set, n.clone()))
    };
    let border_style_get = getter!(ctx, n, |f, c| s(&f.border_style));
    let border_style_set = {
        /// Accept only supported border styles and stage the validated value for PDF writeback.
        fn set(_: &JsValue, args: &[JsValue], name: &FieldKey, c: &mut Context) -> JsResult<JsValue> {
            let v = text(&arg(args, 0), c)?;
            if !["solid", "dashed", "beveled", "inset", "underline"].contains(&v.as_str()) {
                return Err(error("unsupported borderStyle"));
            }
            write(c, name, |f| f.border_style = v)?;
            Ok(JsValue::undefined())
        }
        function(ctx, NativeFunction::from_copy_closure_with_captures(set, n.clone()))
    };
    let user_name_get = getter!(ctx, n, |f, c| s(&f.user_name));
    let user_name_set = {
        /// Bound the tooltip string to 4,096 bytes before staging the field user name.
        fn set(_: &JsValue, args: &[JsValue], name: &FieldKey, c: &mut Context) -> JsResult<JsValue> {
            let v = text(&arg(args, 0), c)?;
            if v.len() > 4096 {
                return Err(error("userName is too long"));
            }
            write(c, name, |f| f.user_name = v)?;
            Ok(JsValue::undefined())
        }
        function(ctx, NativeFunction::from_copy_closure_with_captures(set, n.clone()))
    };
    let stroke_color_get = getter!(ctx, n, |f, c| colour(f.stroke_color.as_deref(), c));
    let stroke_color_set = {
        /// Read the bounded stroke-colour array for validation at the form writeback boundary.
        fn set(_: &JsValue, args: &[JsValue], name: &FieldKey, c: &mut Context) -> JsResult<JsValue> {
            let colour = strings(&arg(args, 0), c)?;
            write(c, name, |f| f.stroke_color = Some(colour.into()))?;
            Ok(JsValue::undefined())
        }
        function(ctx, NativeFunction::from_copy_closure_with_captures(set, n.clone()))
    };
    let rect_get = getter!(ctx, n, |f, c| f.rect.map_or_else(JsValue::undefined, |r| JsArray::from_iter(r.map(JsValue::from), c).into()));
    let rect_set = {
        /// Validate finite ordered rectangle coordinates while permitting zero-sized script overlays.
        fn set(_: &JsValue, args: &[JsValue], name: &FieldKey, c: &mut Context) -> JsResult<JsValue> {
            let a = arg(args, 0).as_object().ok_or_else(|| error("rect needs an array"))?;
            let a = JsArray::from_object(a)?;
            if a.length(c)? != 4 {
                return Err(error("rect needs four coordinates"));
            }
            let mut coords = [0.0; 4];
            for (i, v) in coords.iter_mut().enumerate() {
                *v = a.get(i as u32, c)?.to_number(c)?;
                if !v.is_finite() || v.abs() > 1e7 {
                    return Err(error("rect coordinates are out of range"));
                }
            }
            if coords[2] < coords[0] || coords[1] < coords[3] {
                return Err(error("rect must use left, top, right, bottom order"));
            }
            let v = Some(coords);
            write(c, name, |f| f.rect = v)?;
            Ok(JsValue::undefined())
        }
        function(ctx, NativeFunction::from_copy_closure_with_captures(set, n.clone()))
    };

    /// Read the normal caption of the first button widget and refuse unsupported caption faces.
    fn button_get_caption(_: &JsValue, args: &[JsValue], name: &FieldKey, c: &mut Context) -> JsResult<JsValue> {
        let f = read(c, name)?;
        if f.kind != FieldType::Button {
            return Err(error(format!("{} is not a push button", f.name)));
        }
        let face = if args.is_empty() { 0.0 } else { arg(args, 0).to_number(c)? };
        if !face.is_finite() || face != 0.0 {
            return Err(error("only the normal button face (0) is supported"));
        }
        Ok(s(f.caption.as_deref().unwrap_or("")))
    }
    /// Record a normal-caption setter even when widget zero already matches, allowing all-widget writeback.
    fn button_set_caption(_: &JsValue, args: &[JsValue], name: &FieldKey, c: &mut Context) -> JsResult<JsValue> {
        let f = read(c, name)?;
        if f.kind != FieldType::Button {
            return Err(error("buttonSetCaption is only available on push buttons"));
        }
        let caption_arg = args.first().ok_or_else(|| error("buttonSetCaption requires a caption argument"))?;
        let caption = text_line(caption_arg, c)?;
        let face = if args.get(1).is_none() { 0.0 } else { arg(args, 1).to_number(c)? };
        if !face.is_finite() || face != 0.0 {
            return Err(error("only the normal button face (0) is supported"));
        }
        if host(c)?.borrow().event_name == "Format" {
            return Err(error("buttonSetCaption is not available in a Format event"));
        }
        write(c, name, |f| {
            f.caption = Some(caption);
            f.caption_written = true;
        })?;
        Ok(JsValue::undefined())
    }

    fn get_item_at(_: &JsValue, args: &[JsValue], name: &FieldKey, c: &mut Context) -> JsResult<JsValue> {
        let f = read(c, name)?;
        let i = arg(args, 0).to_number(c)?;
        // bExportValue defaults to true.
        let export = args.get(1).is_none_or(JsValue::to_boolean);
        let i = if i < 0.0 { f.options.len().saturating_sub(1) } else { i as usize };
        let o = f.options.get(i).ok_or_else(|| error(format!("{} has no item {i}", f.name)))?;
        Ok(s(if export { &o.0 } else { &o.1 }))
    }
    fn is_box_checked(_: &JsValue, args: &[JsValue], name: &FieldKey, c: &mut Context) -> JsResult<JsValue> {
        let f = read(c, name)?;
        let i = arg(args, 0).to_number(c)? as usize;
        let on = f.options.get(i).is_some_and(|o| f.value.first() == Some(&o.0));
        Ok(JsValue::from(on))
    }
    fn check_this_box(_: &JsValue, args: &[JsValue], name: &FieldKey, c: &mut Context) -> JsResult<JsValue> {
        let f = read(c, name)?;
        let i = arg(args, 0).to_number(c)? as usize;
        let on = args.get(1).is_none_or(JsValue::to_boolean);
        let export = f.options.get(i).map(|o| o.0.clone()).ok_or_else(|| error(format!("{} has no widget {i}", f.name)))?;
        write(c, name, |f| {
            if on {
                f.value = vec![export];
            } else if f.value.first() == Some(&export) {
                f.value.clear();
            }
        })?;
        Ok(JsValue::undefined())
    }
    fn set_focus(_: &JsValue, _: &[JsValue], name: &FieldKey, c: &mut Context) -> JsResult<JsValue> {
        let field = read(c, name)?;
        let request = match field.object_id {
            Some(object_id) => Request::FocusField { name: field.name, object_id },
            None => Request::Focus(field.name),
        };
        host(c)?.borrow_mut().request(request);
        Ok(JsValue::undefined())
    }

    /// `setAction(cTrigger, cScript)`: install `cScript` as the field's JavaScript for
    /// `cTrigger`, replacing what it ran before; saved with the document (#269).
    fn set_action(_: &JsValue, args: &[JsValue], name: &FieldKey, c: &mut Context) -> JsResult<JsValue> {
        let trigger = text(&arg(args, 0), c)?;
        if !SET_ACTION_TRIGGERS.contains(&trigger.as_str()) {
            return Err(error(format!("setAction: unknown trigger {trigger:?}; use one of {}", SET_ACTION_TRIGGERS.join(", "))));
        }
        let script = text(&arg(args, 1), c)?;
        if let Some(why) = crate::run::refuse(&script) {
            return Err(error(format!("setAction: {why}")));
        }
        write(c, name, |f| {
            f.actions.retain(|(t, _)| *t != trigger);
            f.actions.push((trigger, script));
        })?;
        Ok(JsValue::undefined())
    }
    /// `setItems(oArray)`: replace a combo box's or list box's items. Each item is its text, or
    /// a `[text, exportValue]` pair. The value stays when an item still has it, and otherwise
    /// becomes the first item's (#269).
    fn set_items(_: &JsValue, args: &[JsValue], name: &FieldKey, c: &mut Context) -> JsResult<JsValue> {
        choice(c, name, "setItems")?;
        let list = arg(args, 0).as_object().filter(JsObject::is_array).ok_or_else(|| error("setItems needs an array of items"))?;
        let list = JsArray::from_object(list)?;
        let len = list.length(c)?;
        if len > MAX_ITEMS as u64 {
            return Err(error(format!("setItems: at most {MAX_ITEMS} items")));
        }
        let mut items = Vec::new();
        let mut bytes = 0usize;
        for i in 0..len {
            let item = list.get(i, c)?;
            let (label, export) = match item.as_object().filter(JsObject::is_array) {
                Some(pair) => {
                    let pair = JsArray::from_object(pair.clone())?;
                    let label = text(&pair.get(0, c)?, c)?;
                    let export = pair.get(1, c)?;
                    let export = if export.is_undefined() { label.clone() } else { text(&export, c)? };
                    (label, export)
                }
                None => {
                    let label = text(&item, c)?;
                    (label.clone(), label)
                }
            };
            bytes = bytes.saturating_add(label.len()).saturating_add(export.len());
            if bytes > MAX_ITEM_BYTES {
                return Err(error("setItems: the items are too long"));
            }
            items.push((export, label));
        }
        write(c, name, |f| replace_items(f, items))?;
        Ok(JsValue::undefined())
    }
    /// `clearItems()`: remove every item of a combo box or list box; its value goes with them.
    fn clear_items(_: &JsValue, _: &[JsValue], name: &FieldKey, c: &mut Context) -> JsResult<JsValue> {
        choice(c, name, "clearItems")?;
        write(c, name, |f| replace_items(f, Vec::new()))?;
        Ok(JsValue::undefined())
    }
    /// `insertItemAt(cName, cExport, nIdx)`: add one item to a combo box or list box. The
    /// export value defaults to the text; the index to 0, the top, and -1 or past the end
    /// appends. Same limits as `setItems`.
    fn insert_item_at(_: &JsValue, args: &[JsValue], name: &FieldKey, c: &mut Context) -> JsResult<JsValue> {
        choice(c, name, "insertItemAt")?;
        let label = text(&arg(args, 0), c)?;
        let export = arg(args, 1);
        let export = if export.is_undefined() || export.is_null() { label.clone() } else { text(&export, c)? };
        let index = arg(args, 2);
        let index = if index.is_undefined() { 0.0 } else { index.to_number(c)? };
        // The conversions can run script that changes the items, so read the field after them.
        let f = choice(c, name, "insertItemAt")?;
        let len = f.options.len();
        if len >= MAX_ITEMS {
            return Err(error(format!("insertItemAt: at most {MAX_ITEMS} items")));
        }
        let bytes = f.options.iter().fold(label.len().saturating_add(export.len()), |n, (e, l)| n.saturating_add(e.len()).saturating_add(l.len()));
        if bytes > MAX_ITEM_BYTES {
            return Err(error("insertItemAt: the items are too long"));
        }
        let at = if index >= 0.0 && index < len as f64 { index as usize } else { len };
        let mut items = f.options;
        items.insert(at, (export, label));
        write(c, name, |f| replace_items(f, items))?;
        Ok(JsValue::undefined())
    }
    /// `deleteItemAt(nIdx)`: remove one item of a combo box or list box; with no index, the
    /// selected one.
    fn delete_item_at(_: &JsValue, args: &[JsValue], name: &FieldKey, c: &mut Context) -> JsResult<JsValue> {
        choice(c, name, "deleteItemAt")?;
        let index = arg(args, 0);
        // Converting the index can run script that changes the items, so read the field after it.
        let index = if index.is_undefined() { None } else { Some(index.to_number(c)?) };
        let f = choice(c, name, "deleteItemAt")?;
        let at = match index {
            None => f.options.iter().position(|(export, _)| f.value.contains(export)),
            Some(i) => (i >= 0.0 && i < f.options.len() as f64).then_some(i as usize),
        };
        let at = at.ok_or_else(|| error(format!("deleteItemAt: {} has no such item", f.name)))?;
        let mut items = f.options;
        items.remove(at);
        write(c, name, |f| replace_items(f, items))?;
        Ok(JsValue::undefined())
    }

    let rw = Attribute::CONFIGURABLE | Attribute::ENUMERABLE;
    let set_action = NativeFunction::from_copy_closure_with_captures(set_action, n.clone());
    let set_items = NativeFunction::from_copy_closure_with_captures(set_items, n.clone());
    let clear_items = NativeFunction::from_copy_closure_with_captures(clear_items, n.clone());
    let insert_item_at = NativeFunction::from_copy_closure_with_captures(insert_item_at, n.clone());
    let delete_item_at = NativeFunction::from_copy_closure_with_captures(delete_item_at, n.clone());
    let get_item_at = NativeFunction::from_copy_closure_with_captures(get_item_at, n.clone());
    let is_box_checked = NativeFunction::from_copy_closure_with_captures(is_box_checked, n.clone());
    let check_this_box = NativeFunction::from_copy_closure_with_captures(check_this_box, n.clone());
    let set_focus = NativeFunction::from_copy_closure_with_captures(set_focus, n.clone());
    let button_get_caption = NativeFunction::from_copy_closure_with_captures(button_get_caption, n.clone());
    let button_set_caption = NativeFunction::from_copy_closure_with_captures(button_set_caption, n.clone());
    let button_get_icon = NativeFunction::from_copy_closure_with_captures(crate::icons::get, n.clone());
    let button_set_icon = NativeFunction::from_copy_closure_with_captures(crate::icons::set, n.clone());
    // The owning Doc is the realm itself, not a snapshot of its current metadata.
    // Keep this back-reference non-enumerable so JSON.stringify(field) does not
    // recurse through its document. See the Acrobat API Reference, Field.doc.
    let document = ctx.global_object();
    ObjectInitializer::new(ctx)
        .property(js_string!("doc"), document, Attribute::READONLY)
        .accessor(js_string!("value"), Some(value_get), Some(value_set), rw)
        .accessor(js_string!("valueAsString"), Some(as_string), None, rw)
        .accessor(js_string!("defaultValue"), Some(default), None, rw)
        .accessor(js_string!("type"), Some(kind), None, rw)
        .accessor(js_string!("name"), Some(fname), None, rw)
        .accessor(js_string!("readonly"), Some(readonly_get), Some(readonly_set), rw)
        .accessor(js_string!("required"), Some(required_get), Some(required_set), rw)
        .accessor(js_string!("display"), Some(display_get), Some(display_set), rw)
        .accessor(js_string!("hidden"), Some(hidden_get), Some(hidden_set), rw)
        .accessor(js_string!("numItems"), Some(num_items), None, rw)
        .accessor(js_string!("charLimit"), Some(char_limit), None, rw)
        .accessor(js_string!("exportValues"), Some(export_values), None, rw)
        .accessor(js_string!("currentValueIndices"), Some(indices), None, rw)
        .accessor(js_string!("textColor"), Some(text_color_get), Some(text_color_set), rw)
        .accessor(js_string!("fillColor"), Some(fill_color_get), Some(fill_color_set), rw)
        .accessor(js_string!("textSize"), Some(text_size_get), Some(text_size_set), rw)
        .accessor(js_string!("lineWidth"), Some(line_width_get), Some(line_width_set), rw)
        .accessor(js_string!("borderStyle"), Some(border_style_get), Some(border_style_set), rw)
        .accessor(js_string!("userName"), Some(user_name_get), Some(user_name_set), rw)
        .accessor(js_string!("strokeColor"), Some(stroke_color_get), Some(stroke_color_set), rw)
        .accessor(js_string!("rect"), Some(rect_get), Some(rect_set), rw)
        .function(get_item_at, js_string!("getItemAt"), 2)
        .function(is_box_checked, js_string!("isBoxChecked"), 1)
        .function(check_this_box, js_string!("checkThisBox"), 2)
        .function(set_focus, js_string!("setFocus"), 0)
        .function(set_action, js_string!("setAction"), 2)
        .function(set_items, js_string!("setItems"), 1)
        .function(clear_items, js_string!("clearItems"), 0)
        .function(insert_item_at, js_string!("insertItemAt"), 3)
        .function(delete_item_at, js_string!("deleteItemAt"), 1)
        .function(button_get_icon, js_string!("buttonGetIcon"), 1)
        .function(button_set_icon, js_string!("buttonSetIcon"), 2)
        .function(button_get_caption, js_string!("buttonGetCaption"), 1)
        .function(button_set_caption, js_string!("buttonSetCaption"), 2)
        .build()
}

/// The triggers `field.setAction` takes (Acrobat JavaScript reference, Field.setAction).
const SET_ACTION_TRIGGERS: [&str; 10] =
    ["MouseUp", "MouseDown", "MouseEnter", "MouseExit", "OnFocus", "OnBlur", "Keystroke", "Validate", "Calculate", "Format"];
/// Most items one `setItems` call takes, and most bytes of their texts and export values: a
/// script must not grow a field without bound.
const MAX_ITEMS: usize = 10_000;
const MAX_ITEM_BYTES: usize = 1 << 20;

/// The field, if it is a combo box or list box; `method` names the call that needs one.
fn choice(c: &Context, name: &FieldKey, method: &str) -> JsResult<FieldState> {
    let f = read(c, name)?;
    if !matches!(f.kind, FieldType::ComboBox | FieldType::ListBox) {
        return Err(error(format!("{method}: {} is not a combo box or list box", f.name)));
    }
    Ok(f)
}

/// Give a choice field new items (export value, text). The value stays when an item still has
/// it, and otherwise becomes the first item's, or nothing when there are none (#269).
fn replace_items(f: &mut FieldState, items: Vec<(String, String)>) {
    let kept: Vec<String> = f.value.iter().filter(|v| items.iter().any(|(export, _)| export == *v)).cloned().collect();
    f.value = if kept.is_empty() { items.first().map(|(export, _)| vec![export.clone()]).unwrap_or_default() } else { kept };
    f.options = items;
}

// ── the document (global object) ────────────────────────────────────────────────────────────

pub(crate) fn get_field(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let name = text(&arg(args, 0), ctx)?;
    let exists = host(ctx)?.borrow().fields.iter().any(|f| f.name == name);
    if exists {
        return Ok(field_object(ctx, &name).into());
    }
    // A parent name (e.g. "total" for "total.0"): its first kid stands in, as for groups.
    let prefix = format!("{name}.");
    let kid = host(ctx)?.borrow().fields.iter().find(|f| f.name.starts_with(&prefix)).map(|f| f.name.clone());
    Ok(kid.map_or(JsValue::null(), |k| field_object(ctx, &k).into()))
}

pub(crate) fn get_nth_field_name(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let i = arg(args, 0).to_number(ctx)?;
    let name = host(ctx)?.borrow().fields.get(i.max(0.0) as usize).map(|f| f.name.clone());
    Ok(name.map_or(JsValue::null(), |n| s(&n)))
}

pub(crate) fn reset_form(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    {
        let mut h = host(ctx)?.borrow_mut();
        if h.reset_calls >= crate::MAX_RESET_CALLS {
            h.reset_limit_exceeded = true;
            return Err(error("reset call limit exceeded"));
        }
        h.reset_calls = h.reset_calls.saturating_add(1);
    }
    let names = strings(&arg(args, 0), ctx)?;
    let mut h = host(ctx)?.borrow_mut();
    let queued = h.requests.len();
    h.request(Request::Reset(names));
    // Keep the live shadow and the bounded host request in agreement, including clipped names.
    let Some(Request::Reset(names)) = h.requests.get(queued).cloned() else { return Ok(JsValue::undefined()) };
    let super::host::Host { fields, changed, .. } = &mut *h;
    for (i, field) in std::sync::Arc::make_mut(fields).iter_mut().enumerate() {
        if field.default_known
            && !matches!(field.kind, FieldType::Button | FieldType::Signature)
            && (names.is_empty() || names.iter().any(|n| field.name == *n || field.name.strip_prefix(n).is_some_and(|rest| rest.starts_with('.'))))
        {
            field.value.clone_from(&field.default);
            // Retain the final snapshot even when a later assignment restores the pre-reset value.
            changed.insert(i);
        }
    }
    Ok(JsValue::undefined())
}

pub(crate) fn print(_: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    host(ctx)?.borrow_mut().request(Request::Print);
    Ok(JsValue::undefined())
}

pub(crate) fn submit_form(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let a = arg(args, 0);
    let url = match a.as_object() {
        Some(o) if !o.is_array() => {
            let u = o.get(js_string!("cURL"), ctx)?;
            text(&u, ctx)?
        }
        _ => text(&a, ctx)?,
    };
    host(ctx)?.borrow_mut().request(Request::Submit(url));
    Ok(JsValue::undefined())
}

pub(crate) fn noop(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    Ok(JsValue::undefined())
}

pub(crate) fn num_fields(_: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    Ok(JsValue::from(host(ctx)?.borrow().fields.len() as f64))
}

pub(crate) fn page_num_get(_: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    Ok(JsValue::from(host(ctx)?.borrow().doc.page as f64))
}

pub(crate) fn page_num_set(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let n = arg(args, 0).to_number(ctx)?;
    let mut h = host(ctx)?.borrow_mut();
    let last = h.doc.num_pages.saturating_sub(1);
    let p = (n.max(0.0) as usize).min(last);
    h.doc.page = p;
    h.request(Request::GoToPage(p));
    Ok(JsValue::undefined())
}

// ── page templates (#1429) ──────────────────────────────────────────────────────────────────

/// A Template object (`this.getTemplate(name)`): its `name`, whether it is `hidden` (setting it
/// shows or hides the template's page), and `spawn` to add a page from it.
pub(crate) fn template_object(ctx: &mut Context, name: &str) -> JsObject {
    let n = JsString::from(name);
    fn get_name(_: &JsValue, _: &[JsValue], name: &JsString, _c: &mut Context) -> JsResult<JsValue> {
        Ok(JsValue::from(name.clone()))
    }
    fn get_hidden(_: &JsValue, _: &[JsValue], name: &JsString, c: &mut Context) -> JsResult<JsValue> {
        let name = name.to_std_string_escaped();
        let hidden = host(c)?.borrow().doc.templates.iter().find(|(n, _)| *n == name).is_some_and(|(_, h)| *h);
        Ok(JsValue::from(hidden))
    }
    fn set_hidden(_: &JsValue, args: &[JsValue], name: &JsString, c: &mut Context) -> JsResult<JsValue> {
        let hidden = arg(args, 0).to_boolean();
        let name = name.to_std_string_escaped();
        let mut h = host(c)?.borrow_mut();
        // The script reads back what it set.
        if let Some(t) = h.doc.templates.iter_mut().find(|(n, _)| *n == name) {
            t.1 = hidden;
        }
        h.request(Request::SetTemplateHidden { name, hidden });
        Ok(JsValue::undefined())
    }
    fn spawn(_: &JsValue, args: &[JsValue], name: &JsString, c: &mut Context) -> JsResult<JsValue> {
        let request = spawn_request(name.to_std_string_escaped(), args, 0, c)?;
        host(c)?.borrow_mut().request(request);
        Ok(JsValue::null())
    }
    let rw = Attribute::CONFIGURABLE | Attribute::ENUMERABLE;
    let get_name = function(ctx, NativeFunction::from_copy_closure_with_captures(get_name, n.clone()));
    let get_hidden = function(ctx, NativeFunction::from_copy_closure_with_captures(get_hidden, n.clone()));
    let set_hidden = function(ctx, NativeFunction::from_copy_closure_with_captures(set_hidden, n.clone()));
    let spawn = NativeFunction::from_copy_closure_with_captures(spawn, n);
    ObjectInitializer::new(ctx)
        .accessor(js_string!("name"), Some(get_name), None, rw)
        .accessor(js_string!("hidden"), Some(get_hidden), Some(set_hidden), rw)
        .function(spawn, js_string!("spawn"), 4)
        .build()
}

/// The request for a page from template `name`, from `spawn`'s arguments starting at `first`:
/// `(nPage, bRename, bOverlay)` or one object holding them. As in Acrobat, the page is 0 unless
/// given, and the fields are renamed and the page laid over unless asked otherwise.
fn spawn_request(name: String, args: &[JsValue], first: usize, ctx: &mut Context) -> JsResult<Request> {
    let given = arg(args, first);
    let named = given.as_object().filter(|o| !o.is_array());
    let mut value = |key: &str, index: usize| -> JsResult<JsValue> {
        match &named {
            Some(o) => o.get(JsString::from(key), ctx),
            None => Ok(arg(args, first.saturating_add(index))),
        }
    };
    let (page, rename, overlay) = (value("nPage", 0)?, value("bRename", 1)?, value("bOverlay", 2)?);
    let page = if page.is_undefined() { 0.0 } else { page.to_number(ctx)? };
    // NaN, negative and huge numbers land on the first page and past the last, where the
    // document clamps them.
    let page = if page.is_finite() {
        page.max(0.0).min(usize::MAX as f64) as usize
    } else if page > 0.0 {
        usize::MAX
    } else {
        0
    };
    let flag = |v: &JsValue| if v.is_undefined() { true } else { v.to_boolean() };
    Ok(Request::SpawnTemplate { name, page, rename: flag(&rename), overlay: flag(&overlay) })
}

/// `this.getTemplate(cName)`: the Template object, or `null` when there is none of that name.
pub(crate) fn get_template(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let name = text(&arg(args, 0), ctx)?;
    let exists = host(ctx)?.borrow().doc.templates.iter().any(|(n, _)| *n == name);
    Ok(if exists { template_object(ctx, &name).into() } else { JsValue::null() })
}

/// `this.spawnPageFromTemplate(cTemplate, nPage, bRename, bOverlay)`: the older way to spawn.
pub(crate) fn spawn_page_from_template(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    // `({ cTemplate, nPage, bRename, bOverlay })` names its arguments, the template included.
    let (name, first) = match arg(args, 0).as_object().filter(|o| !o.is_array()) {
        Some(o) => (text(&o.get(js_string!("cTemplate"), ctx)?, ctx)?, 0),
        None => (text(&arg(args, 0), ctx)?, 1),
    };
    if !host(ctx)?.borrow().doc.templates.iter().any(|(n, _)| *n == name) {
        return Err(error(format!("there is no template named {name}")));
    }
    let request = spawn_request(name, args, first, ctx)?;
    host(ctx)?.borrow_mut().request(request);
    Ok(JsValue::null())
}
