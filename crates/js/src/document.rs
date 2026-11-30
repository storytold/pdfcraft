use super::host::{
    FieldKey, arg, charge, colour, error, function, host, kind_of, read, s, strings, text, text_bytes, text_line, value_for, value_of, write,
};
use super::model::{DISPLAY_HIDDEN, DISPLAY_VISIBLE, FieldType, PrintDuplex, PrintSettings, Request};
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
        && h.borrow().field_keys.contains_key(&key)
    {
        h.borrow_mut().objects.insert(key, object.clone());
    }
    object
}
/// Construct live accessors whose identity survives host snapshot refreshes.
fn field_object_new(ctx: &mut Context, name: &str, id: Option<u64>, token: u64) -> JsObject {
    let n = (JsString::from(name), id, token);
    let value_get = function(
        ctx,
        NativeFunction::from_copy_closure_with_captures(
            |_, _, key, ctx| match crate::selected_pdf::field_path(ctx, key) {
                Some(path) => Ok(path),
                None => Ok(value_of(&read(ctx, key)?, ctx)),
            },
            n.clone(),
        ),
    );
    let default_set = {
        fn set(_: &JsValue, args: &[JsValue], name: &FieldKey, c: &mut Context) -> JsResult<JsValue> {
            let values = value_for(kind_of(c, name)?, strings(&arg(args, 0), c)?);
            charge(c, name, |f| text_bytes(&f.default), text_bytes(&values))?;
            write(c, name, |f| {
                f.default = values;
                f.default_known = true;
            })?;
            Ok(JsValue::undefined())
        }
        function(ctx, NativeFunction::from_copy_closure_with_captures(set, n.clone()))
    };
    let value_set = {
        fn set(_: &JsValue, args: &[JsValue], name: &FieldKey, c: &mut Context) -> JsResult<JsValue> {
            let vals = value_for(kind_of(c, name)?, strings(&arg(args, 0), c)?);
            charge(c, name, |f| text_bytes(&f.value), text_bytes(&vals))?;
            crate::selected_pdf::clear_field_path(c, name);
            write(c, name, |f| f.value = vals)?;
            Ok(JsValue::undefined())
        }
        function(ctx, NativeFunction::from_copy_closure_with_captures(set, n.clone()))
    };
    let as_string = function(
        ctx,
        NativeFunction::from_copy_closure_with_captures(
            |_, _, key, ctx| {
                if let Some(path) = crate::selected_pdf::field_path(ctx, key) {
                    return Ok(path);
                }
                let f = read(ctx, key)?;
                Ok(s(&match f.kind {
                    FieldType::CheckBox | FieldType::RadioButton => f.value.first().cloned().unwrap_or_else(|| "Off".into()),
                    _ => f.value.join(","),
                }))
            },
            n.clone(),
        ),
    );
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
            write(c, name, |f| {
                f.display_before_write.get_or_insert(f.display);
                f.display = d.clamp(0, 3);
            })?;
            Ok(JsValue::undefined())
        }
        function(ctx, NativeFunction::from_copy_closure_with_captures(set, n.clone()))
    };
    let hidden_get = getter!(ctx, n, |f, _c| JsValue::from(f.display == DISPLAY_HIDDEN));
    let hidden_set = {
        fn set(_: &JsValue, args: &[JsValue], name: &FieldKey, c: &mut Context) -> JsResult<JsValue> {
            let on = arg(args, 0).to_boolean();
            write(c, name, |f| {
                f.display_before_write.get_or_insert(f.display);
                f.display = if on { DISPLAY_HIDDEN } else { DISPLAY_VISIBLE };
            })?;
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
    let submit_name_get = getter!(ctx, n, |f, _c| s(&f.submit_name));
    let submit_name_set = {
        fn set(_: &JsValue, args: &[JsValue], name: &FieldKey, c: &mut Context) -> JsResult<JsValue> {
            let v = crate::host::text_with_budget(&arg(args, 0), c, 1 << 20, "submitName is too long")?;
            charge(c, name, |f| f.submit_name.len(), v.len())?;
            write(c, name, |f| f.submit_name = v)?;
            Ok(JsValue::undefined())
        }
        function(ctx, NativeFunction::from_copy_closure_with_captures(set, n.clone()))
    };
    let pages_get = getter!(ctx, n, |f, c| if f.pages.len() == 1 {
        JsValue::from(f.pages.first().copied().unwrap_or(-1))
    } else {
        JsArray::from_iter(f.pages.into_iter().map(JsValue::from), c).into()
    });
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
            let v = Some(rect_value(args, c)?);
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
        let f = read(c, name)?;
        if !matches!(f.kind, FieldType::ComboBox | FieldType::ListBox) {
            return Err(error(format!("setItems: {} is not a combo box or list box", f.name)));
        }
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
        write(c, name, |f| {
            let kept: Vec<String> = f.value.iter().filter(|v| items.iter().any(|(export, _)| export == *v)).cloned().collect();
            f.value = if kept.is_empty() { items.first().map(|(export, _)| vec![export.clone()]).unwrap_or_default() } else { kept };
            f.options = items;
        })?;
        Ok(JsValue::undefined())
    }

    let rw = Attribute::CONFIGURABLE | Attribute::ENUMERABLE;
    let set_action = NativeFunction::from_copy_closure_with_captures(set_action, n.clone());
    let set_items = NativeFunction::from_copy_closure_with_captures(set_items, n.clone());
    let get_item_at = NativeFunction::from_copy_closure_with_captures(get_item_at, n.clone());
    let is_box_checked = NativeFunction::from_copy_closure_with_captures(is_box_checked, n.clone());
    let check_this_box = NativeFunction::from_copy_closure_with_captures(check_this_box, n.clone());
    let set_focus = NativeFunction::from_copy_closure_with_captures(set_focus, n.clone());
    let button_get_caption = NativeFunction::from_copy_closure_with_captures(button_get_caption, n.clone());
    let button_set_caption = NativeFunction::from_copy_closure_with_captures(button_set_caption, n.clone());
    let button_get_icon = NativeFunction::from_copy_closure_with_captures(crate::icons::get, n.clone());
    let button_set_icon = NativeFunction::from_copy_closure_with_captures(crate::icons::set, n.clone());
    ObjectInitializer::new(ctx)
        .accessor(js_string!("value"), Some(value_get), Some(value_set), rw)
        .accessor(js_string!("valueAsString"), Some(as_string), None, rw)
        .accessor(js_string!("defaultValue"), Some(default), Some(default_set), rw)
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
        .accessor(js_string!("submitName"), Some(submit_name_get), Some(submit_name_set), rw)
        .accessor(js_string!("page"), Some(pages_get), None, rw)
        .accessor(js_string!("strokeColor"), Some(stroke_color_get), Some(stroke_color_set), rw)
        .accessor(js_string!("rect"), Some(rect_get), Some(rect_set), rw)
        .function(get_item_at, js_string!("getItemAt"), 2)
        .function(is_box_checked, js_string!("isBoxChecked"), 1)
        .function(check_this_box, js_string!("checkThisBox"), 2)
        .function(NativeFunction::from_copy_closure_with_captures(crate::selected_pdf::browse, n.clone()), js_string!("browseForFileToSubmit"), 0)
        .function(set_focus, js_string!("setFocus"), 0)
        .function(set_action, js_string!("setAction"), 2)
        .function(set_items, js_string!("setItems"), 1)
        .function(button_get_icon, js_string!("buttonGetIcon"), 1)
        .function(button_set_icon, js_string!("buttonSetIcon"), 2)
        .function(button_get_caption, js_string!("buttonGetCaption"), 1)
        .function(button_set_caption, js_string!("buttonSetCaption"), 2)
        .function(NativeFunction::from_copy_closure_with_captures(leaf_array, n), js_string!("getArray"), 0)
        .build()
}

/// The triggers `field.setAction` takes (Acrobat JavaScript reference, Field.setAction).
const SET_ACTION_TRIGGERS: [&str; 10] =
    ["MouseUp", "MouseDown", "MouseEnter", "MouseExit", "OnFocus", "OnBlur", "Keystroke", "Validate", "Calculate", "Format"];
/// Most items one `setItems` call takes, and most bytes of their texts and export values: a
/// script must not grow a field without bound.
const MAX_ITEMS: usize = 10_000;
const MAX_ITEM_BYTES: usize = 1 << 20;

// ── the document (global object) ────────────────────────────────────────────────────────────

fn rect_value(args: &[JsValue], c: &mut Context) -> JsResult<[f64; 4]> {
    let coords = rect_coordinates(&arg(args, 0), c)?;
    if coords[2] < coords[0] || coords[1] < coords[3] {
        return Err(error("rect must use left, top, right, bottom order"));
    }
    Ok(coords)
}

pub(crate) fn rect_coordinates(value: &JsValue, c: &mut Context) -> JsResult<[f64; 4]> {
    let a = value.as_object().ok_or_else(|| error("rect needs an array"))?;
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
    Ok(coords)
}

/// A widget selector provides its own rectangle, while the unqualified field uses widget 0.
fn widget_rect_field(ctx: &mut Context, name: &str) -> JsResult<JsValue> {
    let Some((base, index)) = name.rsplit_once('.').and_then(|(base, index)| index.parse::<usize>().ok().map(|index| (base, index))) else {
        return Ok(JsValue::null());
    };
    let key = host(ctx)?
        .borrow()
        .fields
        .iter()
        .find(|f| f.name == base)
        .and_then(|f| (f.rect.is_some() && index <= f.additional_widget_rects.len()).then(|| (JsString::from(base), f.object_id, f.instance_id)));
    let Some(key) = key else { return Ok(JsValue::null()) };
    let get = function(
        ctx,
        NativeFunction::from_copy_closure_with_captures(
            |_, _, (key, index), ctx| {
                let field = read(ctx, key)?;
                let rect = if *index == 0 { field.rect } else { field.additional_widget_rects.get(index - 1).map(|widget| widget.rect) };
                let rect = rect.ok_or_else(|| error("the widget is no longer available"))?;
                Ok(JsArray::from_iter(rect.map(JsValue::from), ctx).into())
            },
            (key.clone(), index),
        ),
    );
    let set = function(
        ctx,
        NativeFunction::from_copy_closure_with_captures(
            |_, args, (key, index), ctx| {
                let rect = rect_value(args, ctx)?;
                let field = read(ctx, key)?;
                if field.rect.is_none() || *index > field.additional_widget_rects.len() {
                    return Err(error("the widget is no longer available"));
                }
                write(ctx, key, |field| {
                    if *index == 0 {
                        field.rect = Some(rect);
                    } else {
                        std::sync::Arc::make_mut(&mut field.additional_widget_rects)[index - 1].rect = rect;
                    }
                })?;
                Ok(JsValue::undefined())
            },
            (key, index),
        ),
    );
    Ok(ObjectInitializer::new(ctx)
        .property(js_string!("name"), s(name), Attribute::READONLY)
        .accessor(js_string!("rect"), Some(get), Some(set), Attribute::CONFIGURABLE)
        .build()
        .into())
}

pub(crate) fn get_field(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let name = text(&arg(args, 0), ctx)?;
    let exists = host(ctx)?.borrow().fields.iter().any(|f| f.name == name);
    if exists {
        return Ok(field_object(ctx, &name).into());
    }
    // A parent name (e.g. "total" for "total.0"): its first kid stands in, as for groups.
    let prefix = format!("{name}.");
    let kid = host(ctx)?.borrow().fields.iter().find(|f| f.name.starts_with(&prefix)).map(|f| f.name.clone());
    let Some(kid) = kid else { return widget_rect_field(ctx, &name) };
    let (id, token) = host(ctx)?.borrow().fields.iter().find(|f| f.name == kid).map_or((None, 0), |f| (f.object_id, f.instance_id));
    let group = field_object_new(ctx, &kid, id, token);
    group.define_property_or_throw(
        js_string!("name"),
        boa_engine::property::PropertyDescriptor::builder().value(s(&name)).configurable(true),
        ctx,
    )?;
    let array = function(ctx, NativeFunction::from_copy_closure_with_captures(group_array, JsString::from(name)));
    group.set(js_string!("getArray"), array, false, ctx)?;
    Ok(group.into())
}

fn leaf_array(_: &JsValue, _: &[JsValue], key: &FieldKey, ctx: &mut Context) -> JsResult<JsValue> {
    let field = read(ctx, key)?;
    let value = field_object_by_id(ctx, &field.name, field.object_id);
    Ok(JsArray::from_iter([value.into()], ctx).into())
}
fn group_array(_: &JsValue, _: &[JsValue], name: &JsString, ctx: &mut Context) -> JsResult<JsValue> {
    let prefix = format!("{}.", name.to_std_string_escaped());
    // Each returned field constructs native accessors. Cap the expansion before creating
    // those objects, just as setItems bounds a document-supplied list.
    let fields: Vec<_> = host(ctx)?
        .borrow()
        .fields
        .iter()
        .filter(|f| f.name.starts_with(&prefix))
        .take(MAX_ITEMS + 1)
        .map(|f| (f.name.clone(), f.object_id))
        .collect();
    if fields.len() > MAX_ITEMS {
        return Err(error("getArray: too many descendant fields"));
    }
    let values: Vec<_> = fields.into_iter().map(|(name, id)| field_object_by_id(ctx, &name, id)).collect();
    Ok(JsArray::from_iter(values.into_iter().map(JsValue::from), ctx).into())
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
    h.calculations_current = false;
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

pub(crate) fn get_print_params(_: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let interaction = ObjectInitializer::new(ctx).property(js_string!("full"), js_string!("full"), Attribute::all()).build();
    let duplex = ObjectInitializer::new(ctx)
        .property(js_string!("Simplex"), js_string!("Simplex"), Attribute::all())
        .property(js_string!("DuplexFlipLongEdge"), js_string!("DuplexFlipLongEdge"), Attribute::all())
        .build();
    let constants = ObjectInitializer::new(ctx)
        .property(js_string!("interactionLevel"), interaction, Attribute::all())
        .property(js_string!("duplexTypes"), duplex, Attribute::all())
        .build();
    Ok(ObjectInitializer::new(ctx)
        .property(js_string!("constants"), constants, Attribute::all())
        .property(js_string!("interactive"), js_string!("full"), Attribute::all())
        .build()
        .into())
}

fn print_pages(value: JsValue, ctx: &mut Context) -> JsResult<Option<Vec<usize>>> {
    // Bound both the work reading the array and the expanded selection.
    const MAX_PAGES: usize = 100_000;
    if value.is_undefined() {
        return Ok(None);
    }
    let array = JsArray::from_object(value.as_object().ok_or_else(|| error("printRange must be an array of page pairs"))?)?;
    let len = array.length(ctx)?;
    if len == 0 || len > MAX_PAGES as u64 {
        return Err(error("printRange is empty or exceeds the page selection limit"));
    }
    let count = host(ctx)?.borrow().doc.num_pages;
    let mut pages = Vec::new();
    for i in 0..len {
        let pair = array.get(i, ctx)?;
        let pair = JsArray::from_object(pair.as_object().ok_or_else(|| error("printRange must contain page pairs"))?)?;
        if pair.length(ctx)? != 2 {
            return Err(error("printRange must contain page pairs"));
        }
        let mut endpoint = |index| {
            let n = pair.get(index, ctx)?.as_number().ok_or_else(|| error("printRange needs integer page positions"))?;
            if n < 0.0 || n >= count as f64 || n.fract() != 0.0 {
                return Err(error("printRange page is outside the document or is not an integer"));
            }
            Ok(n as usize)
        };
        let (first, last) = (endpoint(0)?, endpoint(1)?);
        if first > last || pages.len() + (last - first) + 1 > MAX_PAGES {
            return Err(error("printRange must use ascending pairs within the page selection limit"));
        }
        pages.extend(first..=last);
    }
    Ok(Some(pages))
}

pub(crate) fn print(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let request = if let Some(params) = arg(args, 0).as_object() {
        let interactive = params.get(js_string!("interactive"), ctx)?;
        if !interactive.is_undefined() && interactive.as_string() != Some(js_string!("full")) {
            return Err(error("print requires full interaction"));
        }
        let duplex = params.get(js_string!("DuplexType"), ctx)?;
        let duplex = if duplex.is_undefined() {
            None
        } else if duplex.as_string() == Some(js_string!("Simplex")) {
            Some(PrintDuplex::Simplex)
        } else if duplex.as_string() == Some(js_string!("DuplexFlipLongEdge")) {
            Some(PrintDuplex::LongEdge)
        } else {
            return Err(error("unsupported DuplexType"));
        };
        let pages = print_pages(params.get(js_string!("printRange"), ctx)?, ctx)?;
        if !interactive.is_undefined() || pages.is_some() || duplex.is_some() {
            Request::PrintWithSettings(PrintSettings { pages, duplex })
        } else {
            Request::Print
        }
    } else {
        Request::Print
    };
    host(ctx)?.borrow_mut().request(request);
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
