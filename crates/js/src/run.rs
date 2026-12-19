use super::globals::{event_object, install};
use super::host::{Host, Shared, arg, error, host, text};
use super::model::{DocInfo, Event, FieldState, Limits, Outcome};
use super::{
    Arc, BTreeSet, Context, FunctionObjectBuilder, HostHooks, JsNativeError, JsObject, JsResult, JsString, JsValue, NativeFunction, Realm, RefCell,
    Source, js_string,
};

/// Longest script, in bytes.
pub(crate) const MAX_SCRIPT_BYTES: usize = 256 * 1024;

/// Largest width or precision accepted by `util.printf`.
pub(crate) const MAX_PRINTF_WIDTH_PRECISION: usize = 4096;

/// Longest `util.printf` output, in bytes.
pub(crate) const MAX_PRINTF_OUTPUT_BYTES: usize = 1 << 20;

/// Longest array read item by item (`resetForm`, a field's `value` or colours). A sparse array's
/// length costs the script nothing but the host one string per item; real lists are tiny.
pub(crate) const MAX_ARRAY_LENGTH: u64 = 1 << 20;

/// Longest string converted to the host or built by `repeat` / `padStart` / `padEnd` / `join`, in
/// UTF-16 code units.
pub(crate) const MAX_STRING_UNITS: usize = 64 << 20;
/// Largest `ArrayBuffer` or `SharedArrayBuffer` a script may allocate, in bytes.
const MAX_BUFFER_BYTES: u64 = 16 << 20;

/// Maximum calculated field scripts evaluated by `calculateNow()` during one JavaScript run.
pub(crate) const MAX_CALCULATE_STEPS: usize = 4096;

// The retained document realm also bounds the chains boa's parser descends without brackets
// (`preflight`); bracket, prefix and conditional limits are the nesting guard's.
use crate::nesting::{MAX_BRACKET_DEPTH, MAX_CONDITIONALS, MAX_PREFIX_RUN};

/// Longest active arrow-function chain across the currently open bracket levels.
const MAX_ARROW_FUNCTIONS: usize = 256;

/// Assignment and exponentiation associate right-to-left without increasing bracket depth.
/// Bound active chains, rather than the total operators in independent statements.
const MAX_RIGHT_ASSOCIATIVE_OPERATORS: usize = 4096;

/// The script thread's stack.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) const SCRIPT_STACK: usize = 1 << 30;

/// Persistent document-worker stack, bounded separately from transient legacy runners.
/// Parser/compiler boundary and hostile-input regressions run through the real worker.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) const DOCUMENT_WORKER_STACK: usize = 64 << 20;

mod preflight;

/// Why `source` is refused, if it is: too long, or nested deeper than any form needs, which
/// would overflow the stack in boa's parser ([`crate::nesting`]), or with an arrow-function or
/// right-associative chain longer than the document worker takes ([`preflight`]).
pub(crate) fn refuse(source: &str) -> Option<String> {
    if source.len() > MAX_SCRIPT_BYTES {
        return Some(format!("the script is too long ({} KiB; the limit is {} KiB)", source.len() / 1024, MAX_SCRIPT_BYTES / 1024));
    }
    if crate::nesting::too_deep(source) {
        return Some("the script is nested too deeply to run safely".to_string());
    }
    // A leading `#!` line is a comment (the nesting guard reads it so); blank it for the chain
    // scan, keeping its length.
    match source.strip_prefix("#!") {
        Some(rest) => {
            let end = rest.find(['\n', '\r', '\u{2028}', '\u{2029}']).map_or(source.len(), |i| i + 2);
            let blanked: String = source[..end].chars().map(|_| ' ').chain(source[end..].chars()).collect();
            preflight::refuse(&blanked)
        }
        None => preflight::refuse(source),
    }
}

/// Run `script` for `event`, after the document-level scripts (`doc_scripts`, which define the
/// functions field scripts call), with the form's `fields`.
pub fn run(script: &str, event: &Event, doc: &DocInfo, fields: &[FieldState], doc_scripts: &[String], limits: Limits) -> Outcome {
    run_shared(script, event, doc, Arc::new(fields.to_vec()), doc_scripts, limits)
}

/// Like [`run`], sharing an immutable initial field snapshot. Scripts still get a fresh
/// context; the first field write copies the snapshot, so neither the caller nor another
/// script can observe uncommitted writes. Read-only calculations avoid copying the whole form.
pub fn run_shared(script: &str, event: &Event, doc: &DocInfo, fields: Arc<Vec<FieldState>>, doc_scripts: &[String], limits: Limits) -> Outcome {
    run_shared_calculations(script, event, doc, fields, doc_scripts, &[], limits)
}

/// Like [`run_shared`], with the document's ordered calculated fields available to
/// `calculateNow()` while this context is running. Each tuple contains the target
/// position in `fields` and its source; the engine resolves positions by PDF object identity.
pub fn run_shared_calculations(
    script: &str,
    event: &Event,
    doc: &DocInfo,
    fields: Arc<Vec<FieldState>>,
    doc_scripts: &[String],
    calculations: &[(usize, String)],
    limits: Limits,
) -> Outcome {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let english = crate::format::printd_english();
        let failed =
            |why: String| Outcome { rc: true, value: event.value.clone(), change: event.change.clone(), error: Some(why), ..Default::default() };
        std::thread::scope(|scope| {
            let spawned = std::thread::Builder::new().name("pdfcraft-js".into()).stack_size(SCRIPT_STACK).spawn_scoped(scope, || {
                crate::format::with_english_printd(english, || run_shared_here(script, event, doc, fields, doc_scripts, calculations, limits))
            });
            match spawned {
                Ok(thread) => thread.join().unwrap_or_else(|_| failed("the script stopped with an internal error".into())),
                Err(e) => failed(format!("the script engine could not start: {e}")),
            }
        })
    }
    #[cfg(target_arch = "wasm32")]
    run_shared_here(script, event, doc, fields, doc_scripts, calculations, limits)
}

/// Run a snapshot in a fresh context on the calling thread, skipping document scripts that fail source preflight.
pub(crate) fn run_shared_here(
    script: &str,
    event: &Event,
    doc: &DocInfo,
    fields: Arc<Vec<FieldState>>,
    doc_scripts: &[String],
    calculations: &[(usize, String)],
    limits: Limits,
) -> Outcome {
    let failed = |why: String| Outcome { rc: true, value: event.value.clone(), change: event.change.clone(), error: Some(why), ..Default::default() };
    if let Some(why) = refuse(script) {
        return failed(why);
    }
    // A document script too long or too deeply nested to run safely is skipped and reported,
    // as one that throws is; the others and the script still run (#3940).
    let mut skipped = Vec::new();
    let kept: Vec<(usize, &str)> = doc_scripts
        .iter()
        .enumerate()
        .filter_map(|(i, d)| match refuse(d) {
            Some(why) => {
                skipped.push((i, why));
                None
            }
            None => Some((i, d.as_str())),
        })
        .collect();
    run_here(
        script,
        event,
        doc,
        fields,
        ScriptSetup {
            doc_scripts: &kept,
            skipped: &skipped,
            calculations,
            initialize: true,
            reset_calls: 0,
            calculation_evaluations: 0,
            calculation_limit_exceeded: false,
            call: None,
        },
        limits,
    )
}

/// Host hooks that refuse to compile code from strings (`eval`, `Function` and its generator
/// and async kin). Such code is built at run time, so it never passed [`refuse`], and boa's
/// recursive parser would overflow the stack on a deeply nested one.
pub(crate) struct NoCodeFromStrings;

impl HostHooks for NoCodeFromStrings {
    fn ensure_can_compile_strings(&self, _: Realm, _: &[JsString], _: &JsString, _: bool, _: &mut Context) -> JsResult<()> {
        Err(JsNativeError::typ().with_message("scripts can't compile code from strings (eval, Function)").into())
    }

    fn max_buffer_size(&self, _context: &mut Context) -> u64 {
        MAX_BUFFER_BYTES
    }
}

/// Host hooks that hold code compiled from strings to the checks a script passes ([`refuse`]),
/// for runners that start the script itself through `eval`.
pub(crate) struct CheckedCodeFromStrings;

impl HostHooks for CheckedCodeFromStrings {
    fn ensure_can_compile_strings(&self, _: Realm, parameters: &[JsString], body: &JsString, _: bool, _: &mut Context) -> JsResult<()> {
        let units = parameters.iter().chain(std::iter::once(body)).fold(0usize, |n, s| n.saturating_add(s.len()));
        if units > MAX_SCRIPT_BYTES {
            return Err(JsNativeError::range().with_message("the code is too long to compile").into());
        }
        // As one text: brackets left open in one parameter carry into the next.
        let mut source = parameters.iter().map(JsString::to_std_string_lossy).collect::<Vec<_>>().join(",");
        source.push('\n');
        source.push_str(&body.to_std_string_lossy());
        match refuse(&source) {
            Some(why) => Err(JsNativeError::range().with_message(why).into()),
            None => Ok(()),
        }
    }

    fn max_buffer_size(&self, _context: &mut Context) -> u64 {
        MAX_BUFFER_BYTES
    }
}

fn string_repeat(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    if this.is_null_or_undefined() {
        return Err(error("String.prototype.repeat called on null or undefined"));
    }
    let s = this.to_string(ctx)?;
    let n = arg(args, 0).to_number(ctx)?;
    if n.is_infinite() {
        return Err(JsNativeError::range().with_message("repeat count must be non-negative and finite").into());
    }
    let n = if n.is_nan() { 0.0 } else { n.trunc() };
    if n < 0.0 {
        return Err(JsNativeError::range().with_message("repeat count must be non-negative and finite").into());
    }
    if n == 0.0 || s.is_empty() {
        return Ok(js_string!().into());
    }
    if n > MAX_STRING_UNITS as f64 {
        return Err(JsNativeError::range().with_message(format!("string length exceeds {MAX_STRING_UNITS}")).into());
    }
    let count = n as usize;
    let total = s.len().checked_mul(count).ok_or_else(|| JsNativeError::range().with_message(format!("string length exceeds {MAX_STRING_UNITS}")))?;
    if total > MAX_STRING_UNITS {
        return Err(JsNativeError::range().with_message(format!("string length exceeds {MAX_STRING_UNITS}")).into());
    }
    let unit_vec: Vec<u16> = s.iter().collect();
    let mut out = Vec::with_capacity(total);
    for _ in 0..count {
        out.extend_from_slice(&unit_vec);
    }
    Ok(JsString::from(&out[..]).into())
}

fn string_pad(this: &JsValue, args: &[JsValue], start: bool, ctx: &mut Context) -> JsResult<JsValue> {
    if this.is_null_or_undefined() {
        return Err(error("String.prototype.pad called on null or undefined"));
    }
    let s = this.to_string(ctx)?;
    let max_len = arg(args, 0).to_length(ctx)? as usize;
    if max_len <= s.len() {
        return Ok(s.into());
    }
    let filler = match args.get(1) {
        Some(v) if !v.is_undefined() => v.to_string(ctx)?,
        _ => js_string!(" "),
    };
    if filler.is_empty() {
        return Ok(s.into());
    }
    if max_len > MAX_STRING_UNITS {
        return Err(JsNativeError::range().with_message(format!("string length exceeds {MAX_STRING_UNITS}")).into());
    }
    let fill_len = max_len - s.len();
    let filler_units: Vec<u16> = filler.iter().collect();
    let mut out = Vec::with_capacity(max_len);
    if !start {
        out.extend(s.iter());
    }
    let mut remaining = fill_len;
    while remaining > 0 {
        let take = remaining.min(filler_units.len());
        out.extend_from_slice(&filler_units[..take]);
        remaining -= take;
    }
    if start {
        out.extend(s.iter());
    }
    Ok(JsString::from(&out[..]).into())
}

fn string_pad_start(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    string_pad(this, args, true, ctx)
}

fn string_pad_end(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    string_pad(this, args, false, ctx)
}

fn array_join(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    if this.is_null_or_undefined() {
        return Err(error("Array.prototype.join called on null or undefined"));
    }
    let o = this.to_object(ctx)?;
    let len = o.get(js_string!("length"), ctx)?.to_length(ctx)?;
    if len > MAX_ARRAY_LENGTH {
        return Err(JsNativeError::range().with_message(format!("array length exceeds {MAX_ARRAY_LENGTH}")).into());
    }
    let sep = match args.first() {
        Some(v) if !v.is_undefined() => v.to_string(ctx)?,
        _ => js_string!(","),
    };
    if len == 0 {
        return Ok(js_string!().into());
    }
    let total_sep = (len as usize).saturating_sub(1).saturating_mul(sep.len());
    if total_sep > MAX_STRING_UNITS {
        return Err(JsNativeError::range().with_message(format!("string length exceeds {MAX_STRING_UNITS}")).into());
    }
    let mut units = Vec::new();
    for k in 0..len {
        if k > 0 && !sep.is_empty() {
            units.extend(sep.iter());
        }
        let el = o.get(k, ctx)?;
        if !el.is_null_or_undefined() && &el != this {
            let s = el.to_string(ctx)?;
            if units.len().saturating_add(s.len()) > MAX_STRING_UNITS {
                return Err(JsNativeError::range().with_message(format!("string length exceeds {MAX_STRING_UNITS}")).into());
            }
            units.extend(s.iter());
        }
    }
    Ok(JsString::from(&units[..]).into())
}

struct OriginalToLocaleString(JsObject);

fn array_to_locale_string(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    if this.is_null_or_undefined() {
        return Err(error("Array.prototype.toLocaleString called on null or undefined"));
    }
    let o = this.to_object(ctx)?;
    let len = o.get(js_string!("length"), ctx)?.to_length(ctx)?;
    if len > MAX_ARRAY_LENGTH {
        return Err(JsNativeError::range().with_message(format!("array length exceeds {MAX_ARRAY_LENGTH}")).into());
    }
    let orig = ctx.get_data::<OriginalToLocaleString>().map(|h| h.0.clone()).ok_or_else(|| error("Array.prototype.toLocaleString is unavailable"))?;
    orig.call(this, args, ctx)
}

pub(crate) fn install_intrinsic_limits(ctx: &mut Context) -> JsResult<()> {
    let str_proto = ctx.intrinsics().constructors().string().prototype();
    for (name, len, f) in [
        ("repeat", 1, NativeFunction::from_fn_ptr(string_repeat)),
        ("padStart", 1, NativeFunction::from_fn_ptr(string_pad_start)),
        ("padEnd", 1, NativeFunction::from_fn_ptr(string_pad_end)),
    ] {
        let func = FunctionObjectBuilder::new(ctx.realm(), f).name(JsString::from(name)).length(len).build();
        str_proto.set(JsString::from(name), func, false, ctx)?;
    }
    let arr_proto = ctx.intrinsics().constructors().array().prototype();
    if ctx.get_data::<OriginalToLocaleString>().is_none() {
        let orig = arr_proto.get(js_string!("toLocaleString"), ctx)?;
        let Some(orig_obj) = orig.as_object() else {
            return Err(error("Array.prototype.toLocaleString is not callable"));
        };
        ctx.insert_data(OriginalToLocaleString(orig_obj.clone()));
    }
    for (name, len, f) in
        [("join", 1, NativeFunction::from_fn_ptr(array_join)), ("toLocaleString", 0, NativeFunction::from_fn_ptr(array_to_locale_string))]
    {
        let func = FunctionObjectBuilder::new(ctx.realm(), f).name(JsString::from(name)).length(len).build();
        arr_proto.set(JsString::from(name), func, false, ctx)?;
    }
    Ok(())
}

/// How [`Outcome::doc_errors`] names a failing document script: by its 1-based place.
fn doc_error(index: usize, error: &dyn std::fmt::Display) -> String {
    format!("document script {}: {error}", index.saturating_add(1))
}

/// `doc_scripts` are the document scripts to run with their places among all of them;
/// `skipped` the ones refused before running, with the reason.
pub(crate) struct ScriptSetup<'a> {
    pub(crate) doc_scripts: &'a [(usize, &'a str)],
    pub(crate) skipped: &'a [(usize, String)],
    pub(crate) calculations: &'a [(usize, String)],
    pub(crate) initialize: bool,
    pub(crate) reset_calls: usize,
    pub(crate) calculation_evaluations: usize,
    pub(crate) calculation_limit_exceeded: bool,
    /// A timer's function to call in place of the script (#169).
    pub(crate) call: Option<JsObject>,
}

/// Create a restricted temporary Boa context and convert initialization failures into script outcomes.
fn run_here(script: &str, event: &Event, doc: &DocInfo, fields: Arc<Vec<FieldState>>, setup: ScriptSetup<'_>, limits: Limits) -> Outcome {
    match Context::builder().host_hooks(std::rc::Rc::new(NoCodeFromStrings)).build() {
        Ok(mut ctx) => run_in_context(&mut ctx, script, event, doc, fields, setup, limits),
        Err(e) => Outcome { rc: true, error: Some(format!("the script engine could not start: {e}")), ..Default::default() },
    }
}

/// Replace per-event host state, optionally initialize document scripts, and collect results within runtime limits.
/// Drop the host's field snapshot once a job is over, keeping the rest of the retained host.
pub(crate) fn release_fields(ctx: &Context) {
    if let Ok(h) = host(ctx) {
        h.borrow_mut().fields = Arc::new(Vec::new());
    }
}

/// Switch both the script's `event` and the host's event-specific behaviour.
fn bind_event(ctx: &mut Context, event: &Event) -> JsResult<(JsObject, JsObject)> {
    let (object, store) = event_object(ctx, event)?;
    let mut h = host(ctx)?.borrow_mut();
    h.event_name.clone_from(&event.name);
    h.current_event = object.clone().into();
    Ok((object, store))
}

pub(crate) fn run_in_context(
    ctx: &mut Context,
    script: &str,
    event: &Event,
    doc: &DocInfo,
    fields: Arc<Vec<FieldState>>,
    setup: ScriptSetup<'_>,
    limits: Limits,
) -> Outcome {
    ctx.runtime_limits_mut().set_loop_iteration_limit(limits.loop_iterations);
    ctx.runtime_limits_mut().set_recursion_limit(limits.recursion);
    // A failed install would leave repeat, pad and join unbounded. Refuse the script instead.
    if let Err(e) = install_intrinsic_limits(ctx) {
        let error = Some(format!("the script engine could not start: {e}"));
        return Outcome { rc: true, value: event.value.clone(), change: event.change.clone(), error, ..Default::default() };
    }
    let (icons, mut objects, cached_keys) = ctx
        .remove_data::<Shared>()
        .map(|h| {
            let h = h.into_inner();
            let mut icons = h.icons;
            if h.doc.icon_epoch == doc.icon_epoch {
                icons.retain(|(_, id)| h.doc.icon_versions.get(id) == doc.icon_versions.get(id));
            } else {
                icons.clear();
            }
            // The field identities are those of the previous job when every current key is one
            // of its keys and there are as many (the previous snapshot itself is not retained).
            let same_fields = h.field_keys.len() == fields.len()
                && fields.iter().all(|f| h.field_keys.contains(&crate::host::field_cache_key(&f.name, f.object_id, f.instance_id)));
            (icons, h.objects, same_fields.then_some(h.field_keys))
        })
        .unwrap_or_default();
    let field_keys =
        cached_keys.unwrap_or_else(|| fields.iter().map(|f| crate::host::field_cache_key(&f.name, f.object_id, f.instance_id)).collect());
    objects.retain(|key, _| field_keys.contains(key));
    ctx.insert_data(RefCell::new(Host {
        event_name: String::new(),
        fields,
        icons,
        objects,
        field_keys,
        changed: BTreeSet::new(),
        formatted: BTreeSet::new(),
        alerts: Vec::new(),
        console: Vec::new(),
        requests: Vec::new(),
        doc: doc.clone(),
        calculations: setup.calculations.to_vec(),
        calculate_depth: 0,
        calculation_evaluations: setup.calculation_evaluations,
        calculation_limit_exceeded: setup.calculation_limit_exceeded,
        calculation_work: 0,
        current_event: JsValue::undefined(),
        reset_calls: setup.reset_calls,
        reset_limit_exceeded: false,
        kept: 0,
        retained: 0,
        dropped: 0,
        layers_changed: BTreeSet::new(),
    }));
    let mut out = Outcome { rc: true, value: event.value.clone(), change: event.change.clone(), ..Default::default() };
    let mut doc_errors: Vec<(usize, String)> = setup.skipped.iter().map(|(i, why)| (*i, doc_error(*i, why))).collect();
    let result = (|| -> JsResult<()> {
        if setup.initialize {
            install(ctx)?;
            let get = crate::host::function(ctx, NativeFunction::from_fn_ptr(get_event));
            let set = crate::host::function(ctx, NativeFunction::from_fn_ptr(set_event));
            ctx.global_object().define_property_or_throw(
                js_string!("event"),
                boa_engine::property::PropertyDescriptor::builder().get(get).set(set).enumerable(true).configurable(false),
                ctx,
            )?;
        }
        // Fresh runs (including the English-date retry) evaluate the document scripts
        // and the requested action here. The initialisers must not borrow its target.
        if !setup.doc_scripts.is_empty() {
            bind_event(ctx, &Event::doc("Open"))?;
            // An initializer that throws or reaches a VM limit must not block later scripts.
            // Definitions it made before the error stay available to field scripts (#3940).
            for &(i, d) in setup.doc_scripts {
                if let Err(e) = ctx.eval(Source::from_bytes(d)) {
                    doc_errors.push((i, doc_error(i, &e)));
                }
            }
        }
        let (ev, value_store) = bind_event(ctx, event)?;
        let r = match &setup.call {
            Some(f) => f.call(&JsValue::undefined(), &[], ctx)?,
            None => ctx.eval(Source::from_bytes(script))?,
        };
        if !r.is_undefined() {
            out.result = Some(text(&r, ctx)?);
        }
        let rc = ev.get(js_string!("rc"), ctx)?;
        out.rc = rc.to_boolean();
        let v = ev.get(js_string!("value"), ctx)?;
        out.value = text(&v, ctx)?;
        out.value_set = value_store.get(js_string!("set"), ctx)?.to_boolean();
        let c = ev.get(js_string!("change"), ctx)?;
        out.change = text(&c, ctx)?;
        Ok(())
    })();
    if let Err(e) = result {
        out.execution_refused = matches!(e.as_engine(), Some(boa_engine::error::EngineError::RuntimeLimit(_)));
        out.error = Some(e.to_string());
    }
    doc_errors.sort_by_key(|(i, _)| *i);
    out.doc_errors = doc_errors.into_iter().map(|(_, e)| e).collect();
    if let Some(h) = ctx.remove_data::<Shared>() {
        let mut h = h.into_inner();
        out.reset_limit_exceeded = h.reset_limit_exceeded;
        out.calculation_limit_exceeded = h.calculation_limit_exceeded;
        if h.calculation_limit_exceeded && out.error.is_none() {
            out.error = Some("script calculation work limit exceeded".into());
        }
        out.changed = h.changed.iter().filter_map(|i| h.fields.get(*i).cloned()).collect();
        out.formatted = h.formatted.iter().filter_map(|&i| h.fields.get(i).map(|f| f.name.clone())).collect();
        out.alerts = std::mem::take(&mut h.alerts);
        out.console = std::mem::take(&mut h.console);
        out.requests = std::mem::take(&mut h.requests);
        let layers = std::mem::take(&mut h.layers_changed);
        out.layers = layers.into_iter().filter_map(|i| h.doc.layers.get(i).map(|l| (i, l.on))).collect();
        if h.dropped > 0 {
            out.console.push(format!("the script's messages, console lines and requests passed their limits; {} more were left out", h.dropped));
        }
        ctx.insert_data(RefCell::new(h));
    }
    out.timers = crate::timers::report(ctx);
    out
}

#[cfg(test)]
mod chain_budget_tests {
    use super::refuse;
    /// Shift assignments remain right-associative while comparison tokens consume no chain budget.
    #[test]
    fn comparisons_and_shift_assignments_are_distinguished() {
        for token in ["==", "===", "!=", "!==", "<=", ">="] {
            assert_eq!(refuse(&format!("var a=1;{}true;", format!("if(a{token}1){{;}}").repeat(5000))), None);
        }
        for token in ["=", ">>=", ">>>=", "<<=", "**=", "&&=", "||=", "??="] {
            assert!(refuse(&format!("var a;{}1", format!("a{token}").repeat(5000))).is_some(), "{token}");
        }
    }
    /// Newline boundaries admit flat libraries but never erase a continued expression.
    #[test]
    fn newline_continuations_keep_their_chain_budget() {
        for part in ["a=>\n", "a=\n", "a=function(){}.\nx=", "a=1\n**", "a=1\nin x=", "a=1\ninstanceof x="] {
            assert!(refuse(&format!("{}1", part.repeat(6000))).is_some(), "{part}");
        }
        for newline in ["\n", "\r\n", "/*\n*/", "// comment\n"] {
            let flat = (0..300).map(|i| format!("const f{i}=()=>1{newline}")).collect::<String>();
            assert_eq!(refuse(&flat), None, "{newline:?}");
        }
    }
    /// Inner statement separators must not reset a surrounding expression's active chain.
    #[test]
    fn inner_separators_do_not_erase_enclosing_chains() {
        assert!(refuse(&format!("{}1", "a=function(){;}.x=".repeat(3000))).is_some());
        assert!(refuse(&format!("{}({}1)", "a=>".repeat(200), "b=>".repeat(100))).is_some());
        assert_eq!(refuse(&format!("var s='{}'; /* {} */ true;", "=>=".repeat(5000), "a=".repeat(5000))), None);
    }
}

#[cfg(test)]
mod literal_chain_tests {
    use super::refuse;
    /// Literal semicolons cannot erase a surrounding assignment chain; interpolations remain code.
    #[test]
    fn literal_separators_cannot_bypass_chain_guards() {
        for part in ["a=`;`.x=", "a=/;/.x=", "a=/[;,]/.x="] {
            assert!(refuse(&format!("{}1", part.repeat(6000))).is_some(), "{part}");
        }
        assert!(refuse(&format!("`${{{}1}}`", "a=".repeat(6000))).is_some());
        assert_eq!(refuse(&format!("var x=`{}${{1+1}}`; true;", "=>;=".repeat(6000))), None);
    }
}

#[cfg(test)]
mod review4_lexical_tests {
    use super::refuse;
    /// Function/control blocks may separate statements; array/object/expression contexts may not.
    #[test]
    fn block_statements_and_control_regex_literals_are_not_expression_chains() {
        for head in ["function f(){", "const f=()=>{", "if(true){"] {
            assert_eq!(refuse(&format!("{head}{} }}", "x=1\n".repeat(6000))), None);
        }
        for head in ["if(true)", "while(false)", "for(;false;)", "with({})", "if(false);else", "do"] {
            assert_eq!(refuse(&format!("{head} /{}/.test('x');", "a=".repeat(6000))), None, "{head}");
        }
        for fragment in ["a=({x:1}).x=\n", "a=()=>{x=1\n}.x=\n", "a=(x\n/2).x=\n"] {
            assert!(refuse(&format!("{}1", fragment.repeat(6000))).is_some(), "{fragment}");
        }
    }
}

/// Read the host-owned event binding without redefining a retained global property.
fn get_event(_: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    Ok(host(ctx)?.borrow().current_event.clone())
}
/// Keep script event assignments and nested calculation restoration compatible with frozen globals.
fn set_event(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    host(ctx)?.borrow_mut().current_event = args.first().cloned().unwrap_or_default();
    Ok(JsValue::undefined())
}
