use std::collections::HashSet;

use super::host::host;
use super::instances::instance_manager;
use super::model::{MAX_DEPTH, XfaDoc, XfaEffect, XfaEvent, clip, payload, reset_names};
use super::nodes::{node_index, node_object, noop, resolve_som, resolver, sink};
use super::{
    Attribute, Context, JsResult, JsString, JsValue, NativeFunction, ObjectInitializer, arg, data_object, function, js_string, platform, printd,
    printf, printx, s, scand, text,
};

// ── xfa.host, xfa.layout, xfa.event, app, console ───────────────────────────────────────────

/// Records effect `e` on the host, against the run's limits, as [`XHost::push`] does.
fn effect(ctx: &mut Context, e: XfaEffect) -> JsResult<()> {
    host(ctx)?.borrow_mut().push(e);
    Ok(())
}

/// `event.target.exportDataObject(…)`: the document asks to open or save an attached file.
fn export_data_object(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let (name, open) = data_object(args, ctx)?;
    effect(ctx, XfaEffect::OpenAttachment { name, open })?;
    Ok(JsValue::undefined())
}

/// `app.runtimeHighlight`: whether the viewer highlights form fields.
fn runtime_highlight(_: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    Ok(JsValue::from(host(ctx)?.borrow().doc.highlight))
}

/// `app.runtimeHighlight = on`: asks the viewer to highlight form fields, or to stop.
fn set_runtime_highlight(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let on = arg(args, 0).to_boolean();
    let mut h = host(ctx)?.borrow_mut();
    let e = XfaEffect::Highlight(on);
    // Changed only when the request is kept: past the effect cap the script goes on reading the
    // setting the viewer has.
    if h.doc.highlight != on && h.reserve(&e, payload(&e)) {
        h.doc.highlight = on;
        h.record(e);
    }
    Ok(JsValue::undefined())
}

/// Shows message box `m` and returns the button picked ([`XHost::message_box`]).
fn show(ctx: &mut Context, m: crate::Message) -> JsResult<JsValue> {
    let reply = host(ctx)?.borrow_mut().message_box(m).map_err(super::error)?;
    Ok(JsValue::from(f64::from(reply)))
}

/// `xfa.host.messageBox(message, title, icon, buttons)`: shows the message with its title,
/// icon and buttons, its text and title cut to [`MAX_LINE`] characters, and returns the button
/// picked: 1 OK, 2 Cancel, 3 No, 4 Yes.
fn message_box(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let m = crate::globals::message_box_message(args, ctx)?;
    show(ctx, m)
}

/// `app.alert(cMsg, nIcon, nType, cTitle)` in an XFA form's script: the same message box, its
/// arguments in `app.alert`'s order (or one object with those keys).
fn app_alert(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let m = crate::globals::alert_message(args, ctx)?;
    show(ctx, m)
}

/// A notice that a web service or data source was reached: the method returns false and a
/// message names the connection and its address. PdfCraft never connects.
fn web_service_notice(ctx: &mut Context, name: &str, address: &str) -> JsResult<JsValue> {
    let text = format!("This form fetches data from {address} (connection {name}); PdfCraft doesn't connect to web services or databases");
    let m = crate::Message::plain(text);
    effect(ctx, XfaEffect::MessageBox(m))?;
    Ok(JsValue::from(false))
}

fn web_service_execute(_: &JsValue, _: &[JsValue], captured: &(String, String), ctx: &mut Context) -> JsResult<JsValue> {
    let (name, address) = captured;
    web_service_notice(ctx, name, address)
}

fn source_method(_: &JsValue, _: &[JsValue], captured: &(String, String), ctx: &mut Context) -> JsResult<JsValue> {
    let (name, address) = captured;
    web_service_notice(ctx, name, address)
}

/// The `xfa.connectionSet` object: named connections, each with an `execute()` that returns
/// false and raises a notice naming the connection and its address.
fn connection_set_object(ctx: &mut Context, doc: &XfaDoc) -> JsResult<JsValue> {
    let obj = ObjectInitializer::new(ctx).build();
    for (name, address) in &doc.connections {
        let captured = (name.clone(), address.clone());
        let execute = NativeFunction::from_copy_closure_with_captures(web_service_execute, captured);
        let conn = ObjectInitializer::new(ctx).function(execute, js_string!("execute"), 0).build();
        obj.set(js_string!(name.as_str()), conn, true, ctx)?;
    }
    Ok(obj.into())
}

/// The `xfa.sourceSet` object: named sources, each with `open`/`first`/`next`/`addNew`/`update`
/// that return false and raise a notice naming the source and its address.
fn source_set_object(ctx: &mut Context, doc: &XfaDoc) -> JsResult<JsValue> {
    let obj = ObjectInitializer::new(ctx).build();
    for (name, address) in &doc.sources {
        let captured = (name.clone(), address.clone());
        let open = NativeFunction::from_copy_closure_with_captures(source_method, captured.clone());
        let first = NativeFunction::from_copy_closure_with_captures(source_method, captured.clone());
        let next = NativeFunction::from_copy_closure_with_captures(source_method, captured.clone());
        let add_new = NativeFunction::from_copy_closure_with_captures(source_method, captured.clone());
        let update = NativeFunction::from_copy_closure_with_captures(source_method, captured);
        let src = ObjectInitializer::new(ctx)
            .function(open, js_string!("open"), 0)
            .function(first, js_string!("first"), 0)
            .function(next, js_string!("next"), 0)
            .function(add_new, js_string!("addNew"), 0)
            .function(update, js_string!("update"), 0)
            .build();
        obj.set(js_string!(name.as_str()), src, true, ctx)?;
    }
    Ok(obj.into())
}

/// `xfa.host.resetData(names)`: asks to reset the comma-separated fields, or every field when
/// the list is empty.
fn reset_data(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let list = text(&arg(args, 0), ctx)?;
    effect(ctx, XfaEffect::ResetData(reset_names(&list)))?;
    Ok(JsValue::undefined())
}

/// `xfa.host.print(…)`: asks to print; its arguments are ignored.
fn print(_: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    effect(ctx, XfaEffect::Print)?;
    Ok(JsValue::undefined())
}

/// `xfa.host.beep()` and `app.beep()`: ask to beep.
fn beep(_: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    effect(ctx, XfaEffect::Beep)?;
    Ok(JsValue::undefined())
}

/// `xfa.host.gotoURL(url)` and `app.launchURL(url)`: ask to open the URL.
fn goto_url(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let u = text(&arg(args, 0), ctx)?;
    effect(ctx, XfaEffect::LaunchUrl(u))?;
    Ok(JsValue::undefined())
}

/// `xfa.host.setFocus(target)`: asks to focus the node, given as a node object or as a SOM
/// expression resolved from the current node; an expression that names no node is passed on
/// as written.
fn set_focus(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let target = arg(args, 0);
    let som = match target.as_object() {
        Some(_) if node_index(&target, ctx).is_ok() => {
            let i = node_index(&target, ctx)?;
            host(ctx)?.borrow().nodes.get(i).map(|n| n.som.to_string()).unwrap_or_default()
        }
        _ => {
            let expr = text(&target, ctx)?;
            let h = host(ctx)?.borrow();
            let found = resolve_som(&h, h.current, &expr);
            found.first().and_then(|i| h.nodes.get(*i)).map(|n| n.som.to_string()).unwrap_or(expr)
        }
    };
    effect(ctx, XfaEffect::SetFocus(som))?;
    Ok(JsValue::undefined())
}

/// `app.execMenuItem(name)`: the effect for the request the shared menu table gives the name
/// (Save opens Save As too); an unknown name does nothing.
fn exec_menu_item(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let item = text(&arg(args, 0), ctx)?;
    match crate::menu_item(&item) {
        Some(crate::Request::SaveAs) => effect(ctx, XfaEffect::SaveAs)?,
        Some(crate::Request::Print) => effect(ctx, XfaEffect::Print)?,
        Some(crate::Request::ShowPanel(p)) => effect(ctx, XfaEffect::ShowPanel(p))?,
        _ => {}
    }
    Ok(JsValue::undefined())
}

/// `recalculate(…)` on a node or on `xfa`: records a request to recalculate the form.
pub(super) fn recalculate(_: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    effect(ctx, XfaEffect::Recalculate)?;
    Ok(JsValue::undefined())
}

/// `xfa.layout.relayout()`, `relayoutPageArea()` and `remerge()`: record a request to lay the
/// form out again.
pub(super) fn relayout(_: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    effect(ctx, XfaEffect::Relayout)?;
    Ok(JsValue::undefined())
}

/// `console.println(…)`: adds the line, cut to [`MAX_LINE`] characters, to the run's console
/// output.
fn console_println(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let m = clip(text(&arg(args, 0), ctx)?);
    host(ctx)?.borrow_mut().print(m);
    Ok(JsValue::undefined())
}

/// `xfa.host.response(…)` and `app.response(…)`: always return `null`, as for a canceled dialog.
fn response(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    Ok(JsValue::null())
}

/// `xfa.layout.page(…)`: the current page, 1-based, whatever the argument.
fn layout_page(_: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    Ok(JsValue::from(host(ctx)?.borrow().doc.page as f64 + 1.0))
}

/// `xfa.layout.absPage(…)`: the current page, 0-based, whatever the argument.
fn layout_page0(_: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    Ok(JsValue::from(host(ctx)?.borrow().doc.page as f64))
}

/// `xfa.layout.pageCount()` and `absPageCount()`: the document's page count.
fn layout_page_count(_: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    Ok(JsValue::from(host(ctx)?.borrow().doc.page_count as f64))
}

/// The `xfa.layout` measures `h`, `w`, `x`, `y` and `pageSpan`: always 0.
fn zero(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    Ok(JsValue::from(0.0))
}

/// `xfa.resolveNode(som)`, or `xfa.resolveNodes(som)` when `many`, resolving from the node the
/// script runs on.
fn xfa_resolve(ctx: &mut Context, many: bool) -> JsResult<JsValue> {
    let current = host(ctx)?.borrow().current;
    resolver(ctx, current, many)
}

/// The bare `event`'s `name` and `type` for an XFA `activity`. The activities that are field
/// events in the public JavaScript API reference for PDF forms take that field event's name and
/// the type `Field`: a click is `Mouse Up`, a change `Keystroke` and an exit `Blur` (all three
/// measured on a synthetic form in another viewer), and enter, mouseDown, mouseUp, mouseEnter,
/// mouseExit, calculate and validate the reference's `Focus`, `Mouse Down`, `Mouse Up`,
/// `Mouse Enter`, `Mouse Exit`, `Calculate` and `Validate`. Any other activity (initialize, ready, docReady, preSign, …) has
/// no field event there: it keeps its XFA name and has no type.
pub(super) fn field_event(activity: &str) -> (&str, Option<&'static str>) {
    let name = match activity {
        "click" => "Mouse Up",
        "change" => "Keystroke",
        "exit" => "Blur",
        "enter" => "Focus",
        "mouseDown" => "Mouse Down",
        "mouseUp" => "Mouse Up",
        "mouseEnter" => "Mouse Enter",
        "mouseExit" => "Mouse Exit",
        "calculate" => "Calculate",
        "validate" => "Validate",
        _ => return (activity, None),
    };
    (name, Some("Field"))
}

/// Defines the globals for one script on node `current`: `xfa` (`form`, `host`, `layout`, `event`,
/// `resolveNode` and more; `xfa.event`'s target is that node and its name the activity), a
/// separate global `event` named as [`field_event`] gives, whose target is a document offering
/// `numPages` and `exportDataObject`, `app`, `console`, `util`, and the nodes in scope by name,
/// with `_name` for each repeatable one's instance manager.
pub(super) fn install(ctx: &mut Context, event: &XfaEvent, doc: &XfaDoc, current: usize) -> JsResult<()> {
    let rw = Attribute::CONFIGURABLE;
    let form = node_object(ctx, 0)?;
    let this_node = node_object(ctx, current)?;
    let host_obj = ObjectInitializer::new(ctx)
        .function(NativeFunction::from_fn_ptr(message_box), js_string!("messageBox"), 4)
        .function(NativeFunction::from_fn_ptr(reset_data), js_string!("resetData"), 1)
        .function(NativeFunction::from_fn_ptr(print), js_string!("print"), 8)
        .function(NativeFunction::from_fn_ptr(beep), js_string!("beep"), 1)
        .function(NativeFunction::from_fn_ptr(goto_url), js_string!("gotoURL"), 2)
        .function(NativeFunction::from_fn_ptr(set_focus), js_string!("setFocus"), 1)
        .function(NativeFunction::from_fn_ptr(response), js_string!("response"), 4)
        .function(NativeFunction::from_fn_ptr(noop), js_string!("openList"), 1)
        .function(NativeFunction::from_fn_ptr(noop), js_string!("exportData"), 2)
        .function(NativeFunction::from_fn_ptr(noop), js_string!("importData"), 1)
        .function(NativeFunction::from_fn_ptr(noop), js_string!("pageDown"), 0)
        .function(NativeFunction::from_fn_ptr(noop), js_string!("pageUp"), 0)
        .function(NativeFunction::from_fn_ptr(noop), js_string!("getFocus"), 0)
        .property(js_string!("currentPage"), JsValue::from(doc.page as f64), rw)
        .property(js_string!("numPages"), JsValue::from(doc.page_count as f64), rw)
        .property(js_string!("name"), s("Acrobat"), Attribute::READONLY)
        .property(js_string!("appType"), s("Exchange-Pro"), Attribute::READONLY)
        .property(js_string!("version"), s("11"), Attribute::READONLY)
        .property(js_string!("variation"), s("Full"), Attribute::READONLY)
        .property(js_string!("language"), s("en"), Attribute::READONLY)
        .property(js_string!("platform"), s(platform()), Attribute::READONLY)
        .property(js_string!("calculationsEnabled"), JsValue::from(true), rw)
        .property(js_string!("validationsEnabled"), JsValue::from(true), rw)
        .property(js_string!("title"), s(&doc.file_name), rw)
        .build();
    let layout = ObjectInitializer::new(ctx)
        .function(NativeFunction::from_fn_ptr(layout_page), js_string!("page"), 1)
        .function(NativeFunction::from_fn_ptr(layout_page0), js_string!("absPage"), 1)
        .function(NativeFunction::from_fn_ptr(layout_page_count), js_string!("pageCount"), 0)
        .function(NativeFunction::from_fn_ptr(layout_page_count), js_string!("absPageCount"), 0)
        // On screen every page is a sheet of its own: the sheet is the page, counted from 0
        // as absPage counts (a form shows `sheet(this) + 1` as the sheet number), and the
        // sheet count is the page count.
        .function(NativeFunction::from_fn_ptr(layout_page0), js_string!("sheet"), 1)
        .function(NativeFunction::from_fn_ptr(layout_page_count), js_string!("sheetCount"), 0)
        .function(NativeFunction::from_fn_ptr(relayout), js_string!("relayout"), 0)
        .function(NativeFunction::from_fn_ptr(relayout), js_string!("relayoutPageArea"), 0)
        .function(NativeFunction::from_fn_ptr(zero), js_string!("h"), 2)
        .function(NativeFunction::from_fn_ptr(zero), js_string!("w"), 2)
        .function(NativeFunction::from_fn_ptr(zero), js_string!("x"), 2)
        .function(NativeFunction::from_fn_ptr(zero), js_string!("y"), 2)
        .function(NativeFunction::from_fn_ptr(zero), js_string!("pageSpan"), 1)
        .property(js_string!("ready"), JsValue::from(true), Attribute::READONLY)
        .build();
    // Two event objects: `xfa.event`, named by the activity, whose target is the form node the
    // event happened on, and the bare `event` another viewer gives XFA scripts, named as the
    // matching field event ([`field_event`]), whose target is the document
    // (`event.target.exportDataObject(…)` is how forms open their attached files). The
    // document's `numPages` reads the count `xfa.layout.pageCount()` gives, through the same
    // function.
    let page_count = function(ctx, NativeFunction::from_fn_ptr(layout_page_count));
    let acrobat_doc = ObjectInitializer::new(ctx)
        .function(NativeFunction::from_fn_ptr(export_data_object), js_string!("exportDataObject"), 4)
        .accessor(js_string!("numPages"), Some(page_count), None, rw)
        .build();
    let event_object = |ctx: &mut Context, name: &str, kind: Option<&str>, target: JsValue| {
        let mut o = ObjectInitializer::new(ctx);
        o.property(js_string!("name"), s(name), Attribute::all())
            .property(js_string!("newText"), s(&event.new_text), Attribute::all())
            .property(js_string!("prevText"), s(&event.prev_text), Attribute::all())
            .property(js_string!("fullText"), s(&event.new_text), Attribute::all())
            .property(js_string!("change"), s(""), Attribute::all())
            .property(js_string!("target"), target, Attribute::all())
            .property(js_string!("selStart"), JsValue::from(0.0), Attribute::all())
            .property(js_string!("selEnd"), JsValue::from(0.0), Attribute::all())
            .property(js_string!("cancelAction"), JsValue::from(false), Attribute::all())
            .property(js_string!("reenter"), JsValue::from(false), Attribute::all())
            .property(js_string!("shift"), JsValue::from(false), Attribute::all())
            .property(js_string!("modifier"), JsValue::from(false), Attribute::all())
            .property(js_string!("keyDown"), JsValue::from(false), Attribute::all())
            .property(js_string!("commitKey"), JsValue::from(0.0), Attribute::all())
            .function(NativeFunction::from_fn_ptr(noop), js_string!("emit"), 0)
            .function(NativeFunction::from_fn_ptr(noop), js_string!("reset"), 0);
        if let Some(kind) = kind {
            o.property(js_string!("type"), s(kind), Attribute::all());
        }
        o.build()
    };
    let ev = event_object(ctx, &event.activity, None, this_node.clone());
    let (name, kind) = field_event(&event.activity);
    let acrobat_ev = event_object(ctx, name, kind, acrobat_doc.into());
    let datasets = ObjectInitializer::new(ctx).property(js_string!("data"), form.clone(), rw).build();
    let template = sink(ctx)?;
    let resolve_one = xfa_resolve(ctx, false)?;
    let resolve_many = xfa_resolve(ctx, true)?;
    let connection_set = connection_set_object(ctx, doc)?;
    let source_set = source_set_object(ctx, doc)?;
    let xfa = ObjectInitializer::new(ctx)
        .property(js_string!("form"), form.clone(), rw)
        .property(js_string!("host"), host_obj, rw)
        .property(js_string!("layout"), layout, rw)
        .property(js_string!("event"), ev.clone(), rw)
        .property(js_string!("datasets"), datasets, rw)
        .property(js_string!("record"), form.clone(), rw)
        .property(js_string!("template"), template, rw)
        .property(js_string!("connectionSet"), connection_set, rw)
        .property(js_string!("sourceSet"), source_set, rw)
        .property(js_string!("resolveNode"), resolve_one, rw)
        .property(js_string!("resolveNodes"), resolve_many, rw)
        .function(NativeFunction::from_fn_ptr(recalculate), js_string!("recalculate"), 1)
        .function(NativeFunction::from_fn_ptr(relayout), js_string!("remerge"), 0)
        .build();
    ctx.register_global_property(js_string!("xfa"), xfa, rw)?;
    ctx.register_global_property(js_string!("event"), acrobat_ev, rw)?;
    ctx.register_global_property(js_string!("__xfa_this"), this_node, rw)?;
    let highlight_get = function(ctx, NativeFunction::from_fn_ptr(runtime_highlight));
    let highlight_set = function(ctx, NativeFunction::from_fn_ptr(set_runtime_highlight));
    let app = ObjectInitializer::new(ctx)
        .accessor(js_string!("runtimeHighlight"), Some(highlight_get), Some(highlight_set), rw)
        .function(NativeFunction::from_fn_ptr(app_alert), js_string!("alert"), 4)
        .function(NativeFunction::from_fn_ptr(beep), js_string!("beep"), 1)
        .function(NativeFunction::from_fn_ptr(response), js_string!("response"), 1)
        .function(NativeFunction::from_fn_ptr(goto_url), js_string!("launchURL"), 2)
        .function(NativeFunction::from_fn_ptr(exec_menu_item), js_string!("execMenuItem"), 1)
        .function(NativeFunction::from_fn_ptr(noop), js_string!("setTimeOut"), 2)
        .function(NativeFunction::from_fn_ptr(noop), js_string!("setInterval"), 2)
        .function(NativeFunction::from_fn_ptr(noop), js_string!("clearTimeOut"), 1)
        .function(NativeFunction::from_fn_ptr(noop), js_string!("clearInterval"), 1)
        .property(js_string!("viewerType"), s("Exchange-Pro"), Attribute::READONLY)
        .property(js_string!("viewerVariation"), s("Full"), Attribute::READONLY)
        .property(js_string!("viewerVersion"), JsValue::from(24.0), Attribute::READONLY)
        .property(js_string!("platform"), s(platform()), Attribute::READONLY)
        .property(js_string!("language"), s("ENU"), Attribute::READONLY)
        .build();
    ctx.register_global_property(js_string!("app"), app, rw)?;
    let console = ObjectInitializer::new(ctx)
        .function(NativeFunction::from_fn_ptr(console_println), js_string!("println"), 1)
        .function(NativeFunction::from_fn_ptr(noop), js_string!("show"), 0)
        .function(NativeFunction::from_fn_ptr(noop), js_string!("hide"), 0)
        .function(NativeFunction::from_fn_ptr(noop), js_string!("clear"), 0)
        .build();
    ctx.register_global_property(js_string!("console"), console, rw)?;
    let util = ObjectInitializer::new(ctx)
        .function(NativeFunction::from_fn_ptr(printf), js_string!("printf"), 1)
        .function(NativeFunction::from_fn_ptr(printd), js_string!("printd"), 2)
        .function(NativeFunction::from_fn_ptr(printx), js_string!("printx"), 2)
        .function(NativeFunction::from_fn_ptr(scand), js_string!("scand"), 2)
        .build();
    ctx.register_global_property(js_string!("util"), util, rw)?;
    // Unqualified names: the current node's children, its siblings, then each ancestor's
    // children, the nearest first. Instance managers as `_name`.
    let scopes: Vec<usize> = {
        let h = host(ctx)?.borrow();
        let mut out = vec![current];
        let mut at = h.nodes.get(current).and_then(|n| n.parent);
        let mut guard = 0;
        while let Some(p) = at
            && guard < MAX_DEPTH
        {
            out.push(p);
            at = h.nodes.get(p).and_then(|n| n.parent);
            guard += 1;
        }
        out
    };
    // Names that stay what JavaScript (or this host) means by them: a field called `Date`
    // is reached as `this.parent.Date` or by resolveNode.
    const RESERVED: &[&str] = &[
        "xfa",
        "event",
        "app",
        "console",
        "util",
        "this",
        "__xfa_this",
        "__xfa_src",
        "eval",
        "arguments",
        "globalThis",
        "window",
        "undefined",
        "NaN",
        "Infinity",
        "Object",
        "Function",
        "Array",
        "Number",
        "String",
        "Boolean",
        "Symbol",
        "Date",
        "RegExp",
        "Error",
        "TypeError",
        "RangeError",
        "SyntaxError",
        "Math",
        "JSON",
        "Map",
        "Set",
        "WeakMap",
        "WeakSet",
        "Promise",
        "Proxy",
        "Reflect",
        "parseInt",
        "parseFloat",
        "isNaN",
        "isFinite",
        "encodeURIComponent",
        "decodeURIComponent",
        "encodeURI",
        "decodeURI",
        "escape",
        "unescape",
        "BigInt",
        "ArrayBuffer",
        "DataView",
        "Intl",
    ];
    let mut defined: HashSet<String> = RESERVED.iter().map(ToString::to_string).collect();
    for scope in scopes {
        let kids: Vec<(usize, String, bool)> = {
            let h = host(ctx)?.borrow();
            h.nodes
                .get(scope)
                .map(|n| n.children.iter().filter_map(|&c| h.nodes.get(c).map(|k| (c, k.name.to_string(), k.repeatable && !k.gone))).collect())
                .unwrap_or_default()
        };
        for (c, name, repeatable) in kids {
            if !is_identifier(&name) || defined.contains(&name) {
                continue;
            }
            let obj = node_object(ctx, c)?;
            ctx.register_global_property(JsString::from(name.as_str()), obj, rw)?;
            // The instance manager's name is resolved nearest first too: a nearer `_name`
            // keeps it, and a farther one doesn't replace it.
            let alias = format!("_{name}");
            if repeatable && !defined.contains(&alias) {
                let im = instance_manager(ctx, scope, &name)?;
                ctx.register_global_property(JsString::from(alias.as_str()), im, rw)?;
                defined.insert(alias);
            }
            defined.insert(name);
        }
    }
    Ok(())
}

/// A name a script can write bare. JavaScript names take any Unicode letter, and forms name
/// fields in their own language (`Prénom`); these are the letters the FormCalc lexer accepts.
fn is_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(c) if c.is_alphabetic() || c == '_' || c == '$' => {}
        _ => return false,
    }
    chars.all(|c| c.is_alphanumeric() || c == '_' || c == '$')
        && !matches!(
            name,
            "var"
                | "let"
                | "const"
                | "function"
                | "return"
                | "if"
                | "else"
                | "for"
                | "while"
                | "new"
                | "null"
                | "true"
                | "false"
                | "undefined"
                | "typeof"
        )
}
