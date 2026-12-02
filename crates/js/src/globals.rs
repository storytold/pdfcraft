use super::document::{get_field, get_nth_field_name, noop, num_fields, page_num_get, page_num_set, print, reset_form, submit_form};
use super::format::{printd, printf, printx, scand};
use super::host::{arg, error, function, host, s, strings, text, text_line, text_with_budget};
use super::model::{DISPLAY_HIDDEN, DISPLAY_NO_PRINT, DISPLAY_NO_VIEW, DISPLAY_VISIBLE, Event, Panel, Request};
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
/// given in that order or as one object with those keys, and returns 1 (the OK button).
fn alert(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let m = alert_message(args, ctx)?;
    let (index, recorded) = {
        let mut host = host(ctx)?.borrow_mut();
        let index = host.alerts.len();
        host.alert(m.clone());
        (index, host.alerts.len() != index)
    };
    if (matches!(m.buttons, MessageButtons::Ok) && crate::selected_pdf::defer_alert(ctx, index, recorded)) || !crate::interaction::has_host() {
        return Ok(JsValue::from(1));
    }
    let answer = crate::interaction::ask(ctx, crate::interaction::Prompt::Alert(m.clone()))?;
    let fallback = match m.buttons {
        MessageButtons::Ok => "1",
        MessageButtons::YesNo => "3",
        _ => "2",
    };
    let answer = answer.as_deref().unwrap_or(fallback);
    let accepted = match m.buttons {
        MessageButtons::Ok => ["1"].as_slice(),
        MessageButtons::OkCancel => ["1", "2"].as_slice(),
        MessageButtons::YesNo => ["3", "4"].as_slice(),
        MessageButtons::YesNoCancel => ["2", "3", "4"].as_slice(),
    };
    if answer == "1" && !accepted.contains(&"1") {
        return Ok(JsValue::from(2));
    }
    if !accepted.contains(&answer) {
        return Err(error("invalid alert response"));
    }
    Ok(JsValue::from(answer.parse::<i32>().unwrap_or(2)))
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

/// `app.openDoc(cPath, oDoc)` or `app.openDoc({cPath, oDoc, cFS})`. A selection path
/// opens the temporary PDF. Other local paths queue a viewer request for separate consent
/// (#2081). Only this document can be the base.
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
    if !crate::selected_pdf::primary(ctx) {
        return Err(error("a selected PDF cannot open another document"));
    }
    if let Some(document) = crate::selected_pdf::open(&path, ctx)? {
        return Ok(document);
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

/// The attached file `exportDataObject` names, and whether to open it: from an object
/// (`{cName, nLaunch}`) or from the arguments (`cName, cDIPath, bAllowAuth, nLaunch`). `nLaunch`
/// 1 and 2 open the file; 0 (the default) and any other value save it.
pub(crate) fn data_object(args: &[JsValue], ctx: &mut Context) -> JsResult<(String, bool)> {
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
    Ok((name, launch == 1.0 || launch == 2.0))
}

/// `this.exportDataObject(…)`: asks the viewer to open or save an attached file.
fn export_data_object(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let (name, open) = data_object(args, ctx)?;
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
/// script. A small depth cap stops calculate scripts from recursing forever.
fn calculate_now(_: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    const MAX_CALCULATE_DEPTH: usize = 8;
    let calculations = {
        let shared = host(ctx)?;
        let mut h = shared.borrow_mut();
        if h.calculation_limit_exceeded {
            return Err(error("script calculation work limit exceeded"));
        }
        if h.calculate_depth >= MAX_CALCULATE_DEPTH {
            h.calculation_limit_exceeded = true;
            return Err(error("calculateNow recursion limit exceeded"));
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
    let mut rolled_back = false;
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
                rolled_back = true;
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
        h.calculations_current = !rolled_back && result.is_ok() && restored.is_ok();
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

fn path_get(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    match crate::selected_pdf::source_path(ctx) {
        Some(path) => Ok(s(path)),
        None => document_file_name_get(this, args, ctx),
    }
}

/// Build the information object from the current snapshot, omitting metadata removed by edits.
fn document_info_get(_: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let info = host(ctx)?.borrow().doc.info.clone();
    let mut object = ObjectInitializer::new(ctx);
    for (key, value) in info {
        if let Some(title_case) = match key.as_str() {
            "title" => Some("Title"),
            "author" => Some("Author"),
            "subject" => Some("Subject"),
            "keywords" => Some("Keywords"),
            "creator" => Some("Creator"),
            "producer" => Some("Producer"),
            _ => None,
        } {
            object.property(js_string!(title_case), s(&value), Attribute::all());
        }
        object.property(JsString::from(key.as_str()), s(&value), Attribute::all());
    }
    let object = object.build();
    if standalone_command(ctx).is_ok() {
        Ok(boa_engine::object::builtins::JsProxy::builder(object).set(set_document_info).build(ctx)?.into())
    } else {
        Ok(object.into())
    }
}

fn set_document_info(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    standalone_command(ctx)?;
    let key = arg(args, 1).as_string().ok_or_else(|| error("document info requires a text property name"))?.to_std_string_escaped();
    let value = text_with_budget(&arg(args, 2), ctx, 64 * 1024, "document info value is too long")?;
    let canonical = ["Title", "Author", "Subject", "Keywords", "Creator", "Producer"].into_iter().find(|standard| key.eq_ignore_ascii_case(standard));
    let stored = canonical.unwrap_or(&key);
    if stored.is_empty() || stored.len() > 128 {
        return Err(error("invalid document info property name"));
    }
    let mut h = host(ctx)?.borrow_mut();
    if !h.request(Request::SetInfo { key: stored.to_owned(), value: value.clone() }) {
        return Err(error("script request limit exceeded"));
    }
    let display = canonical.map_or(key.clone(), str::to_ascii_lowercase);
    h.doc.info.retain(|(key, _)| key != &display && key != stored);
    if !value.is_empty() {
        h.doc.info.push((display.clone(), value.clone()));
    }
    drop(h);
    let target = arg(args, 0).as_object().ok_or_else(|| error("document info is unavailable"))?;
    if let Some(standard) = canonical {
        target.set(JsString::from(standard), s(&value), true, ctx)?;
        target.set(JsString::from(display), s(&value), true, ctx)?;
    } else {
        target.set(JsString::from(key), arg(args, 2), true, ctx)?;
    }
    Ok(true.into())
}

pub(crate) fn standalone_command(ctx: &Context) -> JsResult<()> {
    let shared = host(ctx)?;
    let h = shared.borrow();
    if !crate::selected_pdf::primary(ctx) || h.calculate_depth != 0 || h.event_name != "Console" {
        return Err(error("this document operation requires the active document console"));
    }
    Ok(())
}

fn standalone_parameter(args: &[JsValue], index: usize, key: &'static str, ctx: &mut Context) -> JsResult<JsValue> {
    match arg(args, 0).as_object() {
        Some(options) => options.get(js_string!(key), ctx),
        None => Ok(arg(args, index)),
    }
}

fn extract_pages(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    standalone_command(ctx)?;
    let path = standalone_parameter(args, 2, "cPath", ctx)?;
    if !path.is_null_or_undefined() && !text_with_budget(&path, ctx, 4096, "file path is too long")?.is_empty() {
        return Err(error("extractPages opens a new document; use Save As to choose its destination"));
    }
    let count = host(ctx)?.borrow().doc.num_pages;
    let mut page = |index, key, default| {
        let value = standalone_parameter(args, index, key, ctx)?;
        if value.is_undefined() {
            return Ok(default);
        }
        let n = value.to_number(ctx)?;
        if n.fract() != 0.0 || n < 0.0 || n >= count as f64 {
            return Err(error("extractPages requires valid zero-based page indices"));
        }
        Ok(n as usize)
    };
    let start = page(0, "nStart", 0)?;
    let end = page(1, "nEnd", start)?;
    if count == 0 || end < start {
        return Err(error("extractPages requires a nonempty ascending page range"));
    }
    queue_standalone(ctx, Request::ExtractPages { start, end })?;
    Ok(JsValue::undefined())
}

fn queue_standalone(ctx: &Context, request: Request) -> JsResult<()> {
    let mut h = host(ctx)?.borrow_mut();
    if h.requests.iter().any(|r| matches!(r, Request::ExtractPages { .. } | Request::ImportDataObject { .. })) {
        return Err(error("run each standalone file operation separately"));
    }
    if !h.request(request) {
        return Err(error("script request limit exceeded"));
    }
    Ok(())
}

fn import_data_object(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    standalone_command(ctx)?;
    let value = standalone_parameter(args, 0, "cName", ctx)?;
    let name = text_with_budget(&value, ctx, 1024, "attachment name is too long")?;
    if name.trim().is_empty() || name.contains(['/', '\\', '\0']) {
        return Err(error("importDataObject requires a plain attachment name"));
    }
    // The viewer or automation caller selects the file. A script-supplied cDIPath is never used.
    queue_standalone(ctx, Request::ImportDataObject { name })?;
    Ok(JsValue::undefined())
}

/// Install the host API once; live document properties continue reading each job's snapshot.
pub(crate) fn install(ctx: &mut Context) -> JsResult<()> {
    crate::selected_pdf::install(ctx)?;
    let globals: [(&str, usize, NativeFunction); 21] = [
        ("bringToFront", 0, NativeFunction::from_fn_ptr(noop)),
        ("getField", 1, NativeFunction::from_fn_ptr(get_field)),
        ("getNthFieldName", 1, NativeFunction::from_fn_ptr(get_nth_field_name)),
        ("importAnFDF", 1, NativeFunction::from_fn_ptr(crate::form_data::import_fdf)),
        ("importAnXFDF", 1, NativeFunction::from_fn_ptr(crate::form_data::import_xfdf)),
        ("exportAsXFDF", 5, NativeFunction::from_fn_ptr(crate::form_data::export_file)),
        ("exportAsXFDFStr", 5, NativeFunction::from_fn_ptr(crate::form_data::export_string)),
        ("resetForm", 1, NativeFunction::from_fn_ptr(reset_form)),
        ("getPrintParams", 0, NativeFunction::from_fn_ptr(super::document::get_print_params)),
        ("print", 1, NativeFunction::from_fn_ptr(print)),
        ("submitForm", 1, NativeFunction::from_fn_ptr(submit_form)),
        ("mailDoc", 1, NativeFunction::from_fn_ptr(noop)),
        ("calculateNow", 0, NativeFunction::from_fn_ptr(calculate_now)),
        ("getPageBox", 2, NativeFunction::from_fn_ptr(get_page_box)),
        ("AFSimple_Calculate", 2, NativeFunction::from_fn_ptr(af_simple_calculate)),
        ("syncAnnotScan", 0, NativeFunction::from_fn_ptr(noop)),
        ("dirty", 0, NativeFunction::from_fn_ptr(noop)),
        ("extractPages", 3, NativeFunction::from_fn_ptr(extract_pages)),
        ("importDataObject", 2, NativeFunction::from_fn_ptr(import_data_object)),
        ("exportDataObject", 4, NativeFunction::from_fn_ptr(export_data_object)),
        ("getOCGs", 1, NativeFunction::from_fn_ptr(crate::ocg::get_ocgs)),
    ];
    for (name, len, f) in globals {
        ctx.register_global_callable(JsString::from(name), len, f)?;
    }
    let zg = function(ctx, NativeFunction::from_fn_ptr(zoom_get));
    let calculate_get = function(ctx, NativeFunction::from_fn_ptr(|_, _, ctx| Ok(host(ctx)?.borrow().calculate.into())));
    let calculate_set = function(
        ctx,
        NativeFunction::from_fn_ptr(|_, args, ctx| {
            host(ctx)?.borrow_mut().calculate = arg(args, 0).to_boolean();
            Ok(JsValue::undefined())
        }),
    );
    let zs = function(ctx, NativeFunction::from_fn_ptr(zoom_set));

    let border = ObjectInitializer::new(ctx)
        .property(js_string!("s"), s("solid"), Attribute::all())
        .property(js_string!("d"), s("dashed"), Attribute::all())
        .property(js_string!("b"), s("beveled"), Attribute::all())
        .property(js_string!("i"), s("inset"), Attribute::all())
        .property(js_string!("u"), s("underline"), Attribute::all())
        .build();
    ctx.register_global_property(js_string!("border"), border, Attribute::CONFIGURABLE)?;
    let bookmark_root = crate::bookmarks::root(ctx)?;
    ctx.register_global_property(js_string!("bookmarkRoot"), bookmark_root, Attribute::CONFIGURABLE)?;
    let global = ctx.global_object();
    global.define_property_or_throw(
        js_string!("calculate"),
        boa_engine::property::PropertyDescriptor::builder().get(calculate_get.clone()).set(calculate_set.clone()).configurable(true),
        ctx,
    )?;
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
        ("path", path_get),
        ("info", document_info_get),
    ] {
        let getter = function(ctx, NativeFunction::from_fn_ptr(getter));
        global.define_property_or_throw(JsString::from(name), PropertyDescriptor::builder().get(getter).configurable(true), ctx)?;
    }
    // XFA forms check both before they run: every document sees the XFA version, and only an
    // XFA form sees `xfa_installed`.
    ctx.register_global_property(js_string!("xfa_version"), JsValue::from(XFA_VERSION), rw)?;
    if xfa {
        ctx.register_global_property(js_string!("xfa_installed"), JsValue::from(true), rw)?;
    }

    let highlight_get = function(ctx, NativeFunction::from_fn_ptr(runtime_highlight));
    let highlight_set = function(ctx, NativeFunction::from_fn_ptr(set_runtime_highlight));
    let thermometer = crate::viewer::thermometer(ctx)?;
    let app = ObjectInitializer::new(ctx)
        .accessor(js_string!("calculate"), Some(calculate_get), Some(calculate_set), rw)
        .property(js_string!("thermometer"), thermometer, rw)
        .accessor(js_string!("runtimeHighlight"), Some(highlight_get), Some(highlight_set), rw)
        .function(NativeFunction::from_fn_ptr(alert), js_string!("alert"), 1)
        .function(NativeFunction::from_fn_ptr(beep), js_string!("beep"), 0)
        .function(NativeFunction::from_fn_ptr(crate::interaction::response), js_string!("response"), 1)
        .function(NativeFunction::from_fn_ptr(crate::dialogs::execute), js_string!("execDialog"), 1)
        .function(NativeFunction::from_fn_ptr(crate::viewer::add_button), js_string!("addToolButton"), 1)
        .function(NativeFunction::from_fn_ptr(crate::viewer::remove_button), js_string!("removeToolButton"), 1)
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
        .function(NativeFunction::from_fn_ptr(crate::streams::read), js_string!("readFileIntoStream"), 0)
        .function(NativeFunction::from_fn_ptr(crate::streams::string), js_string!("stringFromStream"), 1)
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
    // Document scripts can keep temporary references here without sharing them with other PDFs.
    let globals = ObjectInitializer::new(ctx).build();
    ctx.register_global_property(js_string!("global"), globals, rw)?;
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
    crate::legacy::install(ctx)?;
    crate::templates::install(ctx)?;
    Ok(())
}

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
    // A link action's target is the document (#2081); other events without a field have none.
    let link_document = e.target.is_none() && e.kind == "Link";
    let target = match e.target.as_ref() {
        Some(t) if e.target_id.is_some() => crate::document::field_object_by_id(ctx, t, e.target_id).into(),
        Some(t) => crate::document::field_object(ctx, t).into(),
        None if link_document => ctx.global_object().into(),
        None => JsValue::null(),
    };
    // Not enumerable there, so `JSON.stringify(event)` doesn't walk back into the document.
    let target_attributes = if link_document { Attribute::WRITABLE | Attribute::CONFIGURABLE } else { Attribute::all() };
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
