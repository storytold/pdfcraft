use super::document::{
    get_field, get_nth_field_name, get_template, noop, num_fields, page_num_get, page_num_set, print, reset_form, spawn_page_from_template,
    submit_form, template_object,
};
use super::format::{printd, printf, printx, scand};
use super::host::{arg, error, function, host, s, strings, text, text_line};
use super::model::{DISPLAY_HIDDEN, DISPLAY_NO_PRINT, DISPLAY_NO_VIEW, DISPLAY_VISIBLE, Event, Panel, Request};
use boa_engine::builtins::proxy::Proxy;

use super::{
    Arc, Attribute, Context, JsArray, JsObject, JsResult, JsString, JsValue, Message, MessageButtons, MessageIcon, NativeFunction, ObjectInitializer,
    Source, js_string,
};

// ── app, util, console ──────────────────────────────────────────────────────────────────────

/// A message argument: a string, or an object with `cMsg`, cut to a message's length.
fn message(v: &JsValue, key: &str, ctx: &mut Context) -> JsResult<String> {
    match named_params(v, key, ctx)? {
        Some(o) => {
            let m = o.get(JsString::from(key), ctx)?;
            text_line(&m, ctx)
        }
        None => text_line(v, ctx),
    }
}

/// `v` as a method's single object of named parameters: an object (not an array or function)
/// that has `key`, the parameter every such call names. Any other value, a `new String(…)` or a
/// caught `Error` included, is the first positional argument, read as text.
fn named_params(v: &JsValue, key: &str, ctx: &mut Context) -> JsResult<Option<JsObject>> {
    match v.as_object() {
        Some(o) if !o.is_array() && !o.is_callable() && o.has_property(JsString::from(key), ctx)? => Ok(Some(o.clone())),
        _ => Ok(None),
    }
}

/// A message's title: `v` as text cut to a message's length, `None` when it is missing or empty.
fn title(v: &JsValue, ctx: &mut Context) -> JsResult<Option<String>> {
    Ok(Some(text_line(v, ctx)?).filter(|t| !t.is_empty()))
}

/// An icon or buttons number: `v` as a number, `None` when it is missing or isn't one (a value
/// that can't be converted counts as missing, so a bad argument never stops the message).
fn code(v: &JsValue, ctx: &mut Context) -> Option<f64> {
    if v.is_undefined() || v.is_null() {
        return None;
    }
    v.to_number(ctx).ok()
}

/// `app.alert`'s message: `(cMsg, nIcon, nType, cTitle)`, or one object with those keys (as
/// the JavaScript for Acrobat API Reference allows for every method with named parameters).
pub(crate) fn alert_message(args: &[JsValue], ctx: &mut Context) -> JsResult<Message> {
    let first = arg(args, 0);
    let (text, icon, buttons, t) = match named_params(&first, "cMsg", ctx)? {
        Some(o) => {
            let get = |k: &str, ctx: &mut Context| o.get(JsString::from(k), ctx);
            (get("cMsg", ctx)?, get("nIcon", ctx)?, get("nType", ctx)?, get("cTitle", ctx)?)
        }
        None => (first, arg(args, 1), arg(args, 2), arg(args, 3)),
    };
    Ok(Message {
        text: text_line(&text, ctx)?,
        title: title(&t, ctx)?,
        icon: MessageIcon::from_code(code(&icon, ctx)),
        buttons: MessageButtons::from_code(code(&buttons, ctx)),
    })
}

/// `xfa.host.messageBox`'s message: `(message, title, icon, buttons)`, as the XFA
/// specification orders them.
pub(crate) fn message_box_message(args: &[JsValue], ctx: &mut Context) -> JsResult<Message> {
    Ok(Message {
        text: text_line(&arg(args, 0), ctx)?,
        title: title(&arg(args, 1), ctx)?,
        icon: MessageIcon::from_code(code(&arg(args, 2), ctx)),
        buttons: MessageButtons::from_code(code(&arg(args, 3), ctx)),
    })
}

/// `app.alert(cMsg, nIcon, nType, cTitle)`: records the message with its title, icon and buttons,
/// given in that order or as one object with those keys, and returns the button picked (1 OK,
/// 2 Cancel, 3 No, 4 Yes). Where nobody can be asked (the web build, a script run outside a
/// document's session), that is the buttons' safe default, as when the dialog is closed.
fn alert(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let m = alert_message(args, ctx)?;
    host(ctx)?.borrow_mut().alert(m.clone());
    if !crate::interaction::has_host() {
        return Ok(JsValue::from(i32::from(m.buttons.safe_default())));
    }
    let answer = crate::interaction::ask(crate::interaction::Prompt::Alert(m.clone()))?;
    let reply = m.buttons.reply(answer.as_deref()).ok_or_else(|| error("invalid alert response"))?;
    Ok(JsValue::from(i32::from(reply)))
}

/// `app.beep()`: queues a request to beep.
fn beep(_: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    host(ctx)?.borrow_mut().request(Request::Beep);
    Ok(JsValue::undefined())
}

/// `app.runtimeHighlight`: whether the viewer highlights form fields.
fn runtime_highlight(_: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    Ok(JsValue::from(host(ctx)?.borrow().doc.runtime_highlight))
}

/// `app.runtimeHighlight = on`: asks the viewer to highlight form fields, or to stop. Later reads
/// in the script see the new setting.
fn set_runtime_highlight(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let on = arg(args, 0).to_boolean();
    let mut h = host(ctx)?.borrow_mut();
    if h.doc.runtime_highlight != on {
        // Only the setting the script ends with matters: one request, the latest, under the
        // host's request cap like any other. One the cap drops changes nothing, so the script
        // goes on reading the setting the viewer has.
        h.requests.retain(|r| !matches!(r, Request::Highlight(_)));
        if h.request(Request::Highlight(on)) {
            h.doc.runtime_highlight = on;
        }
    }
    Ok(JsValue::undefined())
}

/// `app.launchURL(cURL)`: queues a request to open the URL, given as a string or as an object
/// with `cURL`.
fn launch_url(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let u = message(&arg(args, 0), "cURL", ctx)?;
    host(ctx)?.borrow_mut().request(Request::LaunchUrl(u));
    Ok(JsValue::undefined())
}

/// `app.openDoc(cPath, oDoc)` or `app.openDoc({cPath, oDoc, cFS})`: queues a request to open
/// the local file `cPath`, relative to this document. Only this document may be the base and
/// only the local file system is supported; other options are refused. The viewer asks the
/// user first, so no document object can be returned: the call answers null (#2081).
fn open_doc(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let unset = |v: &JsValue| v.is_undefined() || v.is_null();
    // Only this context's own document object (not a lookalike, proxy or inherited object).
    let this_document = |v: &JsValue, ctx: &Context| unset(v) || v.as_object().is_some_and(|o| JsObject::equals(&o, &ctx.global_object()));
    let first = arg(args, 0);
    let path = match first.as_object().filter(|o| !o.is_array() && !o.is_callable()) {
        Some(o) => {
            if !args.iter().skip(1).all(unset) {
                return Err(error("unsupported openDoc options"));
            }
            let fs = o.get(js_string!("cFS"), ctx)?;
            let base = o.get(js_string!("oDoc"), ctx)?;
            if (!fs.is_undefined() && !text(&fs, ctx)?.is_empty()) || !this_document(&base, ctx) {
                return Err(error("openDoc supports only the current document's local file system"));
            }
            text(&o.get(js_string!("cPath"), ctx)?, ctx)?
        }
        None => {
            if !this_document(&arg(args, 1), ctx) || !args.iter().skip(2).all(unset) {
                return Err(error("unsupported openDoc options"));
            }
            text(&first, ctx)?
        }
    };
    if path.is_empty() || path.len() > 4096 {
        return Err(error("invalid openDoc path"));
    }
    let shared = host(ctx)?;
    let mut h = shared.borrow_mut();
    // A field's calculation runs unasked, here through `calculateNow`: as when it runs on its
    // own (`JsOutput::absorb`), it may not open another document.
    if h.calculate_depth > 0 {
        h.print(format!("A field script asked to open the document {path}; only a button, a link or the console may open another document"));
    } else {
        h.request(Request::OpenDoc(path));
    }
    Ok(JsValue::null())
}

/// Whether `o` or an object it inherits from holds `key`, looked up without running script code:
/// a Proxy on the way (its traps could throw or have effects) ends the search with `false`, so an
/// option that cannot be inspected safely is not reported and never fails the export.
fn has_plain_key(o: &JsObject, key: &str, ctx: &mut Context) -> bool {
    let mut at = Some(o.clone());
    while let Some(obj) = at {
        if obj.is::<Proxy>() {
            return false;
        }
        if obj.has_own_property(JsString::from(key), ctx).unwrap_or(false) {
            return true;
        }
        at = obj.prototype();
    }
    false
}

/// The notice that `exportDataObject` ignored a path or authentication option.
pub(crate) const IGNORED_OPTIONS: &str = "PdfCraft ignores cDIPath and bAllowAuth in exportDataObject().";

/// The attached file, whether to open it and whether options were ignored: from an object
/// (`{cName, nLaunch}`) or from the arguments (`cName, cDIPath, bAllowAuth, nLaunch`). `nLaunch`
/// 1 and 2 open the file; 0 (the default) and any other value save it.
pub(crate) fn data_object(args: &[JsValue], ctx: &mut Context) -> JsResult<(String, bool, bool)> {
    let first = arg(args, 0);
    // Any object of named parameters is read by key, one without `cName` too, so a missing name
    // is refused rather than read as the object's text.
    let named = first.as_object().filter(|o| !o.is_array() && !o.is_callable());
    let name = match &named {
        Some(o) => text_line(&o.get(js_string!("cName"), ctx)?, ctx)?,
        None => text_line(&first, ctx)?,
    };
    if name.is_empty() {
        return Err(error("exportDataObject needs cName, the attached file's name"));
    }
    let launch = match &named {
        Some(o) => o.get(js_string!("nLaunch"), ctx)?,
        None => arg(args, 3),
    };
    let launch = if launch.is_undefined() || launch.is_null() { 0.0 } else { launch.to_number(ctx)? };
    // Check for named options without evaluating getters or logging paths.
    let ignored = match named {
        Some(o) => has_plain_key(&o, "cDIPath", ctx) || has_plain_key(&o, "bAllowAuth", ctx),
        None => args.iter().skip(1).take(2).any(|v| !v.is_undefined() && !v.is_null()),
    };
    Ok((name, launch == 1.0 || launch == 2.0, ignored))
}

/// A Text annotation has a fixed-size icon. Like the comment tool, take
/// its top left corner, in default (not rotated) user space.
fn note_anchor(o: &JsObject, ctx: &mut Context) -> JsResult<[f64; 2]> {
    let point = o.get(js_string!("point"), ctx)?;
    let rect = o.get(js_string!("rect"), ctx)?;
    let invalid = || error("addAnnot needs either a point or a rectangle with finite coordinates");
    let (value, n) = match (point.is_undefined(), rect.is_undefined()) {
        (false, true) => (point, 2),
        (true, false) => (rect, 4),
        _ => return Err(invalid()),
    };
    let a = JsArray::from_object(value.as_object().filter(|o| o.is_array()).ok_or_else(invalid)?.clone())?;
    if a.length(ctx)? != n {
        return Err(invalid());
    }
    let mut read = |i: u32| a.get(i, ctx)?.as_number().filter(|v| v.is_finite() && v.abs() <= f64::from(f32::MAX)).ok_or_else(invalid);
    let (x, y) = (read(0)?, read(1)?);
    if n == 2 {
        return Ok([x, y]);
    }
    let (x2, y2) = (read(2)?, read(3)?);
    if x == x2 || y == y2 {
        return Err(invalid());
    }
    host(ctx)?.borrow_mut().print("addAnnot uses the rectangle's top left corner and the standard note size".into());
    Ok([x.min(x2), y.max(y2)])
}

/// Queue the edit after all getters have run, without borrowing the host
/// across a call into user code. The returned object is a creation snapshot.
fn add_annot(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    use boa_engine::property::PropertyKey;
    let o = named_params(&arg(args, 0), "type", ctx)?.ok_or_else(|| error("addAnnot needs an annotation description"))?;
    if text(&o.get(js_string!("type"), ctx)?, ctx)? != "Text" {
        return Err(error("addAnnot supports only Text notes"));
    }
    for key in o.own_property_keys(ctx)? {
        if !matches!(key, PropertyKey::String(k) if matches!(k.to_std_string_escaped().as_str(),"type"|"page"|"point"|"rect"|"author"|"contents")) {
            return Err(error("addAnnot supports only type, page, point or rect, author and contents"));
        }
    }
    let page = o
        .get(js_string!("page"), ctx)?
        .as_number()
        .filter(|v| *v >= 0.0 && v.fract() == 0.0 && *v < usize::MAX as f64)
        .ok_or_else(|| error("addAnnot needs a zero-based integer page"))? as usize;
    let at = note_anchor(&o, ctx)?;
    let author = text(&o.get(js_string!("author"), ctx)?, ctx)?;
    let contents = text(&o.get(js_string!("contents"), ctx)?, ctx)?;
    {
        let mut h = host(ctx)?.borrow_mut();
        if h.calculate_depth != 0 || !matches!(h.event_name.as_str(), "Console" | "Mouse Up") {
            return Err(error("addAnnot requires a click or the console"));
        }
        if page >= h.doc.num_pages {
            return Err(error("addAnnot page is outside the document"));
        }
        if h.requests.iter().any(|r| matches!(r, Request::AddNote { .. })) {
            return Err(error("addAnnot supports one note per run"));
        }
        if !h.request(Request::AddNote { page, at, author: author.clone(), contents: contents.clone() }) {
            return Err(error("addAnnot exceeds the script request limit"));
        }
        h.print("addAnnot returns a snapshot. Later changes to it do not edit the note.".into());
    }
    let point = JsArray::from_iter(at.into_iter().map(JsValue::from), ctx);
    let attr = Attribute::READONLY | Attribute::ENUMERABLE;
    Ok(ObjectInitializer::new(ctx)
        .property(js_string!("type"), s("Text"), attr)
        .property(js_string!("page"), page, attr)
        .property(js_string!("point"), point, attr)
        .property(js_string!("contents"), s(&contents), attr)
        .property(js_string!("author"), s(&author), attr)
        .build()
        .into())
}

/// `this.exportDataObject(…)`: asks the viewer to open or save an attached file.
fn export_data_object(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let (name, open, ignored) = data_object(args, ctx)?;
    if ignored {
        host(ctx)?.borrow_mut().notice(IGNORED_OPTIONS);
    }
    host(ctx)?.borrow_mut().request(Request::OpenAttachment { name, open });
    Ok(JsValue::undefined())
}

/// What `app.execMenuItem(name)` asks for, for the menu items forms use: the side panels, Print
/// and Save As. Other items do nothing.
pub(crate) fn menu_item(name: &str) -> Option<Request> {
    Some(match name {
        "ShowHideFileAttachment" => Request::ShowPanel(Panel::Attachments),
        "ShowHideBookmarks" => Request::ShowPanel(Panel::Bookmarks),
        "ShowHideThumbnails" => Request::ShowPanel(Panel::Pages),
        "ShowHideSignatures" => Request::ShowPanel(Panel::Signatures),
        "ShowHideOptCont" => Request::ShowPanel(Panel::Layers),
        "Print" => Request::Print,
        // Save opens Save As too, as it always has for XFA forms' buttons: a click on a form
        // never overwrites the file unasked.
        "SaveAs" | "Save" => Request::SaveAs,
        _ => return None,
    })
}

/// `app.execMenuItem(name)`: queues the request [`menu_item`] gives for the name (Save opens
/// Save As too); an unknown name does nothing.
fn exec_menu_item(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let item = text(&arg(args, 0), ctx)?;
    if let Some(r) = menu_item(&item) {
        host(ctx)?.borrow_mut().request(r);
    }
    Ok(JsValue::undefined())
}

/// Return a page box in Acrobat's rotated-user-space order: left, top, right, bottom.
fn get_page_box(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let name = arg(args, 0);
    let name = if name.is_undefined() {
        "Crop".to_string()
    } else {
        name.as_string().ok_or_else(|| error("getPageBox box name must be a string"))?.to_std_string_escaped()
    };
    let which = match name.as_str() {
        "Media" | "MediaBox" => 0,
        "Crop" | "CropBox" => 1,
        "Bleed" | "BleedBox" => 2,
        "Trim" | "TrimBox" => 3,
        "Art" | "ArtBox" => 4,
        _ => return Err(error("getPageBox box name must be Media, Crop, Trim, Bleed, or Art")),
    };
    let page_value = arg(args, 1);
    let page = if page_value.is_undefined() {
        0
    } else {
        if !page_value.is_number() {
            return Err(error("getPageBox page must be a non-negative in-range integer"));
        }
        let page = page_value.to_number(ctx)?;
        if !page.is_finite() || page < 0.0 || page.fract() != 0.0 || page >= usize::MAX as f64 {
            return Err(error("getPageBox page must be a non-negative in-range integer"));
        }
        page as usize
    };
    let (rect, rotation, crop) = {
        let h = host(ctx)?.borrow();
        let boxes = h.doc.page_boxes.get(page).ok_or_else(|| error("getPageBox page is outside the document"))?;
        let rotation = h.doc.page_rotations.get(page).copied().unwrap_or(0);
        (boxes[which], rotation, boxes[1])
    };
    let rotated = crate::rotate_rect(rect, crop, rotation);
    if !rotated.iter().all(|value| value.is_finite()) {
        return Err(error("getPageBox returned non-finite coordinates"));
    }
    Ok(JsArray::from_iter(rotated.into_iter().map(JsValue::from), ctx).into())
}

/// Write a bounded line to the script console.
fn println(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let m = text_line(&arg(args, 0), ctx)?;
    host(ctx)?.borrow_mut().print(m);
    Ok(JsValue::undefined())
}

fn console_clear(_: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    host(ctx)?.borrow_mut().console.clear();
    Ok(JsValue::undefined())
}

/// Recalculate fields in the document's `/CO` order against the writes already made by this
/// script. A call made while that pass is running (a calculate script that calls
/// `calculateNow()`, which forms made in Acrobat do) does nothing: the pass already under way
/// computes every field, and starting another would only recurse.
fn calculate_now(_: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let calculations = {
        let shared = host(ctx)?;
        let mut h = shared.borrow_mut();
        if h.calculation_limit_exceeded {
            return Err(error("script calculation work limit exceeded"));
        }
        if h.calculate_depth > 0 {
            return Ok(JsValue::undefined());
        }
        h.calculate_depth += 1;
        h.calculations.clone()
    };
    let previous_event = match ctx.global_object().get(js_string!("event"), ctx) {
        Ok(event) => event,
        Err(error) => {
            if let Ok(shared) = host(ctx) {
                let mut h = shared.borrow_mut();
                h.calculate_depth = h.calculate_depth.saturating_sub(1);
            }
            return Err(error);
        }
    };
    let result = (|| {
        for (index, script) in calculations {
            let Some(field) = host(ctx)?.borrow().fields.get(index).cloned() else { continue };
            {
                let shared = host(ctx)?;
                let mut h = shared.borrow_mut();
                if h.calculation_limit_exceeded || h.calculation_evaluations >= super::run::MAX_CALCULATE_STEPS {
                    h.calculation_limit_exceeded = true;
                    return Err(error("script calculation work limit exceeded"));
                }
                h.calculation_evaluations += 1;
                if let Some(why) = super::run::refuse(&script) {
                    h.calculation_limit_exceeded = true;
                    return Err(error(why));
                }
            }
            let mut event = Event::field("Calculate", &field.name, &field.value.first().cloned().unwrap_or_default());
            event.target_id = field.object_id;
            let (object, value_store) = event_object(ctx, &event)?;
            ctx.global_object().set(js_string!("event"), object.clone(), true, ctx)?;
            let (fields_before, changed_before, formatted_before) = {
                let shared = host(ctx)?;
                let h = shared.borrow();
                (Arc::clone(&h.fields), h.changed.clone(), h.formatted.clone())
            };
            if let Err(err) = ctx.eval(Source::from_bytes(&script)) {
                let shared = host(ctx)?;
                let mut h = shared.borrow_mut();
                if err.as_engine().is_some() || h.calculation_limit_exceeded || h.reset_limit_exceeded {
                    return Err(err);
                }
                h.fields = fields_before;
                h.changed = changed_before;
                h.formatted = formatted_before;
                h.print(format!("Calculate {}: {err}", field.name));
                continue;
            }
            drop(fields_before);
            if host(ctx)?.borrow().calculation_limit_exceeded {
                return Err(error("script calculation work limit exceeded"));
            }
            let rc = object.get(js_string!("rc"), ctx)?;
            if !rc.to_boolean() {
                continue;
            }
            if !value_store.get(js_string!("set"), ctx)?.to_boolean() {
                continue;
            }
            let value = object.get(js_string!("value"), ctx)?;
            let value = text(&value, ctx)?;
            let shared = host(ctx)?;
            let mut h = shared.borrow_mut();
            if index < h.fields.len() {
                let target = Arc::make_mut(&mut h.fields).get_mut(index).ok_or_else(|| error("the field is no longer available"))?;
                super::host::set_value(target, vec![value]);
                h.changed.insert(index);
                h.formatted.insert(index);
            }
        }
        Ok(JsValue::undefined())
    })();
    let restored = ctx.global_object().set(js_string!("event"), previous_event, true, ctx).map(|_| JsValue::undefined());
    if let Ok(shared) = host(ctx) {
        let mut h = shared.borrow_mut();
        h.calculate_depth = h.calculate_depth.saturating_sub(1);
    }
    result.and(restored)
}

/// Acrobat's built-in calculation helper, used by the scripts written by its Calculate tab.
/// `AFSimple_Calculate(op, names)`, with the semantics of the native Simple calculation
/// (`pdfcraft_forms::af::calculate`), so a total read right after `calculateNow()` is the one the
/// commit path writes: a name also stands for every field under it (`b` sums `b.c` and `b.d`),
/// each field counts its first value, and values are read as `AFMakeNumber` reads typed text
/// (currency, `%`, group separators, a comma decimal separator), anything else counting as 0.
fn af_simple_calculate(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let op = text(&arg(args, 0), ctx)?;
    let names = strings(&arg(args, 1), ctx)?;
    let fields = host(ctx)?.borrow().fields.clone();
    // Charge selector comparisons before group expansion; the iterator keeps memory independent
    // of how often selectors overlap or duplicate the same field.
    let selector_bytes = names.iter().fold(0usize, |n, s| n.saturating_add(s.len()));
    let work = fields.len().saturating_mul(names.len().saturating_add(selector_bytes));
    let shared = host(ctx)?;
    let mut h = shared.borrow_mut();
    h.calculation_work = h.calculation_work.saturating_add(work);
    let exhausted = h.calculation_work > 1 << 24;
    h.calculation_limit_exceeded |= exhausted;
    drop(h);
    if exhausted {
        return Err(error("calculation field lookup exceeds its work limit"));
    }
    let mut values = names
        .iter()
        .flat_map(|name| fields.iter().filter(move |f| f.name == *name || f.name.strip_prefix(name).is_some_and(|rest| rest.starts_with('.'))))
        .filter_map(|field| field.value.first())
        .map(|v| make_number(v).unwrap_or(0.0))
        .peekable();
    let result = match op.as_str() {
        "SUM" => values.sum(),
        "PRD" if values.peek().is_none() => 0.0,
        "PRD" => values.product(),
        "AVG" => {
            let (count, total) = values.fold((0usize, 0.0), |(n, sum), v| (n.saturating_add(1), sum + v));
            if count == 0 { 0.0 } else { total / count as f64 }
        }
        "MIN" => values.reduce(f64::min).unwrap_or(0.0),
        "MAX" => values.reduce(f64::max).unwrap_or(0.0),
        _ => 0.0,
    };
    Ok(s(&if result.is_finite() { js_number(result) } else { "0".into() }))
}

/// `AFMakeNumber`'s reading of typed text, as `pdfcraft_forms::af::make_number` has it: currency
/// symbols, spaces, `'` and `%` ignored, `(7)` negative, and a comma the decimal separator when
/// it comes last (`1.234,56`) or is not followed by exactly three digits.
fn make_number(s: &str) -> Option<f64> {
    let t: String = s.trim().chars().filter(|c| !c.is_whitespace() && !matches!(c, '$' | '€' | '£' | '¥' | '\'' | '%')).collect();
    if t.is_empty() {
        return None;
    }
    let neg = t.starts_with('(') && t.ends_with(')');
    let t = t.trim_start_matches('(').trim_end_matches(')');
    let normalized = match (t.rfind(','), t.rfind('.')) {
        (Some(c), Some(d)) if c > d => t.replace('.', "").replace(',', "."),
        (Some(c), None) if t.len() - c - 1 != 3 => t.replace(',', "."),
        _ => t.replace(',', ""),
    };
    let v: f64 = normalized.parse().ok()?;
    v.is_finite().then_some(if neg { -v } else { v })
}

/// A number as JavaScript prints it (integers without a fraction), as the native calculation
/// writes it.
fn js_number(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 1e15 { format!("{}", v as i64) } else { format!("{v}") }
}

/// Mirror the native forms range rule in a mixed Validate script. Only a failure
/// changes rc, so a previous rejection cannot accidentally be cleared.
/// As in the native forms parser (`parse_validate`), an enabled bound that fails to convert
/// to a finite number deliberately raises an error instead of counting as missing.
fn af_range_validate(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let bound = |flag, position, ctx: &mut Context| -> JsResult<Option<f64>> {
        if !arg(args, flag).to_boolean() {
            return Ok(None);
        }
        let n = arg(args, position).to_number(ctx)?;
        if !n.is_finite() {
            return Err(error("AFRange_Validate requires finite bounds"));
        }
        Ok(Some(n))
    };
    let min = bound(0, 1, ctx)?;
    let max = bound(2, 3, ctx)?;
    let event = ctx.global_object().get(js_string!("event"), ctx)?.as_object().ok_or_else(|| error("AFRange_Validate needs an event"))?;
    let raw = event.get(js_string!("value"), ctx)?;
    let value = super::host::text_with_budget(&raw, ctx, super::xfa::MAX_PAYLOAD, "validation value too long")?;
    if let Some(n) = make_number(&value)
        && (min.is_some_and(|m| n < m) || max.is_some_and(|m| n > m))
    {
        let mut limits = Vec::new();
        if let Some(low) = min {
            limits.push(format!("greater than or equal to {}", js_number(low)));
        }
        if let Some(high) = max {
            limits.push(format!("less than or equal to {}", js_number(high)));
        }
        event.set(js_string!("rc"), false, true, ctx)?;
        host(ctx)?.borrow_mut().alert(Message::plain(format!("Invalid value: must be {}.", limits.join(" and "))));
    }
    Ok(JsValue::undefined())
}

/// The `color` object: each named color (`transparent`, `black`, `red`, `cyan`, `gray`, …) as
/// an array of its color space (`T`, `G`, `RGB` or `CMYK`) followed by its components.
fn color_object(ctx: &mut Context) -> JsObject {
    let mut entries: Vec<(&str, Vec<JsValue>)> = vec![
        ("transparent", vec![s("T")]),
        ("black", vec![s("G"), 0.into()]),
        ("white", vec![s("G"), 1.into()]),
        ("red", vec![s("RGB"), 1.into(), 0.into(), 0.into()]),
        ("green", vec![s("RGB"), 0.into(), 1.into(), 0.into()]),
        ("blue", vec![s("RGB"), 0.into(), 0.into(), 1.into()]),
        ("cyan", vec![s("CMYK"), 1.into(), 0.into(), 0.into(), 0.into()]),
        ("magenta", vec![s("CMYK"), 0.into(), 1.into(), 0.into(), 0.into()]),
        ("yellow", vec![s("CMYK"), 0.into(), 0.into(), 1.into(), 0.into()]),
        ("dkGray", vec![s("G"), JsValue::from(0.25)]),
        ("gray", vec![s("G"), JsValue::from(0.5)]),
        ("ltGray", vec![s("G"), JsValue::from(0.75)]),
    ];
    let arrays: Vec<(&str, JsValue)> = entries.drain(..).map(|(k, v)| (k, JsArray::from_iter(v, ctx).into())).collect();
    let mut o = ObjectInitializer::new(ctx);
    for (k, v) in arrays {
        o.property(JsString::from(k), v, Attribute::all());
    }
    o.build()
}

/// The XFA version scripts see as `xfa_version`.
const XFA_VERSION: f64 = 3.5;

/// Read the current zoom percentage, defaulting unset snapshots to actual size.
fn zoom_get(_: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let z = host(ctx)?.borrow().doc.zoom;
    Ok(JsValue::from(if z > 0.0 { z } else { 100.0 }))
}
/// Validate the requested percentage, update its live value and queue a native viewer zoom request.
fn zoom_set(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let z = arg(args, 0).to_number(ctx)?;
    if !z.is_finite() || !(1.0..=6400.0).contains(&z) {
        return Err(error("zoom must be between 1 and 6400"));
    }
    let shared = host(ctx)?;
    let mut host = shared.borrow_mut();
    if host.request(Request::Zoom(z)) {
        host.doc.zoom = z;
    }
    Ok(JsValue::undefined())
}
/// Read the current page count after page insertion/deletion without resetting script globals.
fn num_pages_get(_: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    Ok(JsValue::from(host(ctx)?.borrow().doc.num_pages as f64))
}

/// Read the current file name, including a completed Save As in this retained realm.
fn document_file_name_get(_: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    Ok(s(&host(ctx)?.borrow().doc.file_name))
}

/// Build the information object from the current snapshot, omitting metadata removed by edits.
fn document_info_get(_: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let info = host(ctx)?.borrow().doc.info.clone();
    let mut object = ObjectInitializer::new(ctx);
    for (key, value) in info {
        object.property(JsString::from(key.as_str()), s(&value), Attribute::all());
    }
    Ok(object.build().into())
}

/// Install the host API once; live document properties continue reading each job's snapshot.
pub(crate) fn install(ctx: &mut Context) -> JsResult<()> {
    let globals: [(&str, usize, NativeFunction); 16] = [
        ("getField", 1, NativeFunction::from_fn_ptr(get_field)),
        ("getNthFieldName", 1, NativeFunction::from_fn_ptr(get_nth_field_name)),
        ("resetForm", 1, NativeFunction::from_fn_ptr(reset_form)),
        ("addAnnot", 1, NativeFunction::from_fn_ptr(add_annot)),
        ("print", 1, NativeFunction::from_fn_ptr(print)),
        ("submitForm", 1, NativeFunction::from_fn_ptr(submit_form)),
        ("mailDoc", 1, NativeFunction::from_fn_ptr(noop)),
        ("calculateNow", 0, NativeFunction::from_fn_ptr(calculate_now)),
        ("getPageBox", 2, NativeFunction::from_fn_ptr(get_page_box)),
        ("AFSimple_Calculate", 2, NativeFunction::from_fn_ptr(af_simple_calculate)),
        ("syncAnnotScan", 0, NativeFunction::from_fn_ptr(noop)),
        ("dirty", 0, NativeFunction::from_fn_ptr(noop)),
        ("getTemplate", 1, NativeFunction::from_fn_ptr(get_template)),
        ("spawnPageFromTemplate", 5, NativeFunction::from_fn_ptr(spawn_page_from_template)),
        ("exportDataObject", 4, NativeFunction::from_fn_ptr(export_data_object)),
        ("getOCGs", 1, NativeFunction::from_fn_ptr(crate::ocg::get_ocgs)),
    ];
    ctx.register_global_callable(js_string!("AFRange_Validate"), 4, NativeFunction::from_fn_ptr(af_range_validate))?;
    for (name, len, f) in globals {
        ctx.register_global_callable(JsString::from(name), len, f)?;
    }
    let zg = function(ctx, NativeFunction::from_fn_ptr(zoom_get));
    let zs = function(ctx, NativeFunction::from_fn_ptr(zoom_set));

    let border = ObjectInitializer::new(ctx)
        .property(js_string!("s"), s("solid"), Attribute::all())
        .property(js_string!("d"), s("dashed"), Attribute::all())
        .property(js_string!("b"), s("beveled"), Attribute::all())
        .property(js_string!("i"), s("inset"), Attribute::all())
        .property(js_string!("u"), s("underline"), Attribute::all())
        .build();
    ctx.register_global_property(js_string!("border"), border, Attribute::CONFIGURABLE)?;
    let global = ctx.global_object();
    global.define_property_or_throw(
        js_string!("zoom"),
        boa_engine::property::PropertyDescriptor::builder().get(zg).set(zs).configurable(true).build(),
        ctx,
    )?;
    let rw = Attribute::CONFIGURABLE;
    let nf = function(ctx, NativeFunction::from_fn_ptr(num_fields));
    let pg = function(ctx, NativeFunction::from_fn_ptr(page_num_get));
    let ps = function(ctx, NativeFunction::from_fn_ptr(page_num_set));
    let xfa = host(ctx)?.borrow().doc.xfa;
    use boa_engine::property::PropertyDescriptor;
    global.define_property_or_throw(js_string!("numFields"), PropertyDescriptor::builder().get(nf).configurable(true), ctx)?;
    global.define_property_or_throw(js_string!("pageNum"), PropertyDescriptor::builder().get(pg).set(ps).configurable(true), ctx)?;
    for (name, getter) in [
        ("numPages", num_pages_get as fn(&JsValue, &[JsValue], &mut Context) -> JsResult<JsValue>),
        ("documentFileName", document_file_name_get),
        ("info", document_info_get),
    ] {
        let getter = function(ctx, NativeFunction::from_fn_ptr(getter));
        global.define_property_or_throw(JsString::from(name), PropertyDescriptor::builder().get(getter).configurable(true), ctx)?;
    }
    // `this.templates`: every page template, as Template objects (#1429).
    let names: Vec<String> = host(ctx)?.borrow().doc.templates.iter().map(|(n, _)| n.clone()).collect();
    let templates: Vec<JsValue> = names.iter().map(|n| template_object(ctx, n).into()).collect();
    let templates = JsArray::from_iter(templates, ctx);
    ctx.register_global_property(js_string!("templates"), templates, rw)?;
    // XFA forms check both before they run: every document sees the XFA version, and only an
    // XFA form sees `xfa_installed`.
    ctx.register_global_property(js_string!("xfa_version"), JsValue::from(XFA_VERSION), rw)?;
    if xfa {
        ctx.register_global_property(js_string!("xfa_installed"), JsValue::from(true), rw)?;
    }

    let highlight_get = function(ctx, NativeFunction::from_fn_ptr(runtime_highlight));
    let highlight_set = function(ctx, NativeFunction::from_fn_ptr(set_runtime_highlight));
    let app = ObjectInitializer::new(ctx)
        .accessor(js_string!("runtimeHighlight"), Some(highlight_get), Some(highlight_set), rw)
        .function(NativeFunction::from_fn_ptr(alert), js_string!("alert"), 1)
        .function(NativeFunction::from_fn_ptr(beep), js_string!("beep"), 0)
        .function(NativeFunction::from_fn_ptr(crate::interaction::response), js_string!("response"), 1)
        .function(NativeFunction::from_fn_ptr(launch_url), js_string!("launchURL"), 2)
        .function(NativeFunction::from_fn_ptr(crate::interaction::popup_menu), js_string!("popUpMenuEx"), 0)
        .function(NativeFunction::from_fn_ptr(open_doc), js_string!("openDoc"), 1)
        .function(NativeFunction::from_fn_ptr(exec_menu_item), js_string!("execMenuItem"), 1)
        .function(NativeFunction::from_fn_ptr(crate::timers::set_time_out), js_string!("setTimeOut"), 2)
        .function(NativeFunction::from_fn_ptr(crate::timers::set_interval), js_string!("setInterval"), 2)
        .function(NativeFunction::from_fn_ptr(crate::timers::clear), js_string!("clearTimeOut"), 1)
        .function(NativeFunction::from_fn_ptr(crate::timers::clear), js_string!("clearInterval"), 1)
        .property(js_string!("viewerType"), s("Exchange-Pro"), Attribute::READONLY)
        .property(js_string!("viewerVariation"), s("Full"), Attribute::READONLY)
        .property(js_string!("viewerVersion"), JsValue::from(24.0), Attribute::READONLY)
        .property(js_string!("formsVersion"), JsValue::from(24.0), Attribute::READONLY)
        .property(js_string!("platform"), s(platform()), Attribute::READONLY)
        .property(js_string!("language"), s("ENU"), Attribute::READONLY)
        .build();
    ctx.register_global_property(js_string!("app"), app, rw)?;
    let util = ObjectInitializer::new(ctx)
        .function(NativeFunction::from_fn_ptr(printf), js_string!("printf"), 1)
        .function(NativeFunction::from_fn_ptr(printd), js_string!("printd"), 2)
        .function(NativeFunction::from_fn_ptr(printx), js_string!("printx"), 2)
        .function(NativeFunction::from_fn_ptr(scand), js_string!("scand"), 2)
        .build();
    ctx.register_global_property(js_string!("util"), util, rw)?;
    let console = ObjectInitializer::new(ctx)
        .function(NativeFunction::from_fn_ptr(println), js_string!("println"), 1)
        .function(NativeFunction::from_fn_ptr(noop), js_string!("show"), 0)
        .function(NativeFunction::from_fn_ptr(noop), js_string!("hide"), 0)
        .function(NativeFunction::from_fn_ptr(console_clear), js_string!("clear"), 0)
        .build();
    ctx.register_global_property(js_string!("console"), console, rw)?;
    let display = ObjectInitializer::new(ctx)
        .property(js_string!("visible"), DISPLAY_VISIBLE, Attribute::READONLY)
        .property(js_string!("hidden"), DISPLAY_HIDDEN, Attribute::READONLY)
        .property(js_string!("noPrint"), DISPLAY_NO_PRINT, Attribute::READONLY)
        .property(js_string!("noView"), DISPLAY_NO_VIEW, Attribute::READONLY)
        .build();
    ctx.register_global_property(js_string!("display"), display, rw)?;
    let color = color_object(ctx);
    ctx.register_global_property(js_string!("color"), color, rw)?;
    crate::source::install(ctx)?;
    Ok(())
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn platform() -> &'static str {
    // A calculation can read $host.platform in a loop. Cross into the browser once
    // per thread and keep only the family exposed to forms.
    thread_local! {
        static FAMILY: &'static str = {
            let reported = js_sys::Reflect::get(&js_sys::global(), &"navigator".into())
                .and_then(|navigator| js_sys::Reflect::get(&navigator, &"platform".into()))
                .ok()
                .and_then(|v| v.as_string());
            browser_platform(reported.as_deref())
        };
    }
    FAMILY.with(|family| *family)
}

#[cfg(any(target_arch = "wasm32", test))]
fn browser_platform(reported: Option<&str>) -> &'static str {
    match reported {
        Some(p) if p.starts_with("Win") => "WIN",
        Some(p) if p.starts_with("Mac") => "MAC",
        _ => "UNIX",
    }
}

#[test]
fn browser_scripts_get_the_platform_family_without_the_architecture() {
    assert_eq!(browser_platform(Some("Win32")), "WIN");
    assert_eq!(browser_platform(Some("MacIntel")), "MAC");
    assert_eq!(browser_platform(Some("Linux x86_64")), "UNIX");
    assert_eq!(browser_platform(Some("Unknown")), "UNIX");
    assert_eq!(browser_platform(None), "UNIX");
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn platform() -> &'static str {
    if cfg!(target_os = "macos") {
        "MAC"
    } else if cfg!(target_os = "windows") {
        "WIN"
    } else {
        "UNIX"
    }
}

/// The `event` object for `e`, and the store behind its `value`: `value` holds what the script
/// reads and writes, and `set` turns true once the script assigns `event.value`, even the value it
/// already had. The store is out of the script's reach.
pub(crate) fn event_object(ctx: &mut Context, e: &Event) -> JsResult<(JsObject, JsObject)> {
    fn get(_: &JsValue, _: &[JsValue], store: &JsObject, c: &mut Context) -> JsResult<JsValue> {
        store.get(js_string!("value"), c)
    }
    fn set(_: &JsValue, args: &[JsValue], store: &JsObject, c: &mut Context) -> JsResult<JsValue> {
        store.set(js_string!("value"), arg(args, 0), false, c)?;
        store.set(js_string!("set"), true, false, c)?;
        Ok(JsValue::undefined())
    }
    let store = ObjectInitializer::new(ctx)
        .property(js_string!("value"), s(&e.value), Attribute::all())
        .property(js_string!("set"), false, Attribute::all())
        .build();
    let value_get = function(ctx, NativeFunction::from_copy_closure_with_captures(get, store.clone()));
    let value_set = function(ctx, NativeFunction::from_copy_closure_with_captures(set, store.clone()));
    // Document, page and link events target the Doc; field events keep their Field target.
    // Console input keeps none: the reference names no target for its console event.
    let console = e.kind == "Doc" && e.name == "Console";
    let document_target = e.target.is_none() && !console && matches!(e.kind.as_str(), "Doc" | "Page" | "Link");
    let target = match e.target.as_ref() {
        Some(t) if e.target_id.is_some() => crate::document::field_object_by_id(ctx, t, e.target_id).into(),
        Some(t) => crate::document::field_object(ctx, t).into(),
        None if document_target => ctx.global_object().into(),
        None => JsValue::null(),
    };
    // Not enumerable there, so `JSON.stringify(event)` doesn't walk back into the document.
    let target_attributes = if document_target { Attribute::WRITABLE | Attribute::CONFIGURABLE } else { Attribute::all() };
    let event = ObjectInitializer::new(ctx)
        .property(js_string!("name"), s(&e.name), Attribute::all())
        .property(js_string!("type"), s(&e.kind), Attribute::all())
        .accessor(js_string!("value"), Some(value_get), Some(value_set), Attribute::CONFIGURABLE | Attribute::ENUMERABLE)
        .property(js_string!("change"), s(&e.change), Attribute::all())
        .property(js_string!("changeEx"), s(&e.change), Attribute::all())
        .property(js_string!("willCommit"), e.will_commit, Attribute::all())
        .property(js_string!("rc"), true, Attribute::all())
        .property(js_string!("target"), target, target_attributes)
        .property(js_string!("targetName"), s(e.target.as_deref().unwrap_or("")), Attribute::all())
        .property(js_string!("selStart"), 0, Attribute::all())
        .property(js_string!("selEnd"), 0, Attribute::all())
        .property(js_string!("commitKey"), 0, Attribute::all())
        .property(js_string!("modifier"), false, Attribute::all())
        .property(js_string!("shift"), false, Attribute::all())
        .build();
    Ok((event, store))
}
