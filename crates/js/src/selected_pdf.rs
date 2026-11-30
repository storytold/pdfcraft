//! A user-selected AcroForm is a temporary second realm in the current invocation.
use crate::host::{FieldKey, Shared, arg, error, host, read, s, text_with_budget};
use crate::{Context, FieldState, FieldType, JsObject, JsResult, JsValue, js_string, session::Job};
use boa_engine::realm::Realm;
use std::{cell::RefCell, collections::HashSet, sync::Arc};

/// An inert snapshot prepared by the engine after checking the source's copy permission.
#[derive(Clone)]
pub struct SelectedPdf {
    pub job: Arc<Job>,
    pub bytes: Arc<Vec<u8>>,
}

/// Distinguish source references from the destination's 48-bit PDF object identities.
pub const SOURCE_ICON: u64 = 1 << 63;
const MAX_TEMP_BUTTONS: usize = 4096;

#[derive(Default)]
struct Selection {
    field: Option<FieldKey>,
    pending: Option<SelectedPdf>,
    attempted: bool,
    opened: bool,
    failure: Option<&'static str>,
    deferred_alerts: Vec<usize>,
    source_bytes: Option<Arc<Vec<u8>>>,
    source_buttons: HashSet<u64>,
    carrier: Option<Carrier>,
    sheet_import: bool,
}

struct Carrier {
    page: usize,
    page_edits: usize,
    buttons: std::ops::RangeInclusive<u64>,
}

struct Primary(Realm);
struct Source(Realm, Shared);
type SelectionState = RefCell<Selection>;

const PATH: &str = "/pdfcraft-selected/source.pdf";

pub(crate) fn begin(ctx: &mut Context) {
    ctx.insert_data(Primary(ctx.realm().clone()));
    ctx.insert_data(SelectionState::default());
}

pub(crate) fn primary(ctx: &Context) -> bool {
    ctx.get_data::<Primary>().is_none_or(|p| &p.0 == ctx.realm())
}

pub(crate) fn source_host(ctx: &Context) -> JsResult<&Shared> {
    ctx.get_data::<Source>().filter(|source| &source.0 == ctx.realm()).map(|source| &source.1).ok_or_else(|| error("the selected PDF is closed"))
}

pub(crate) fn finish(ctx: &mut Context, out: &mut crate::Outcome) {
    drop_source(ctx);
    if let Ok(shared) = host(ctx) {
        shared.borrow_mut().icons.retain(|(_, id)| id & SOURCE_ICON == 0);
    }
    if let Some(selection) = ctx.remove_data::<SelectionState>().map(|state| state.into_inner())
        && selection.attempted
    {
        out.error = out
            .error
            .take()
            .or_else(|| selection.failure.or(selection.carrier.map(|_| "The temporary icon page was not removed")).map(str::to_owned));
        let edited = !out.changed.is_empty()
            || !out.page_changes.is_empty()
            || !out.document_changes.is_empty()
            || out.requests.iter().any(|request| matches!(request, crate::Request::Reset(_)));
        out.execution_refused |= out.error.is_some() || crate::interaction::cancelled() || (!selection.opened && edited);
        if out.execution_refused {
            let mut index = 0;
            out.alerts.retain(|_| {
                let keep = !selection.deferred_alerts.contains(&index);
                index += 1;
                keep
            });
        } else {
            out.post_commit_alerts = selection.deferred_alerts.iter().filter_map(|&index| out.alerts.get(index).cloned()).collect();
            if out.changed.iter().any(|field| field.icon.is_some_and(|id| id & SOURCE_ICON != 0)) {
                out.selected_icon_source = selection.source_bytes;
            }
        }
    }
}

pub(crate) fn defer_alert(ctx: &Context, index: usize, recorded: bool) -> bool {
    if !primary(ctx) {
        return false;
    }
    let Some(selection) = ctx.get_data::<SelectionState>() else { return false };
    let mut selection = selection.borrow_mut();
    if selection.opened && recorded {
        selection.deferred_alerts.push(index);
    }
    selection.opened
}

pub(crate) fn shift_alert_indices(ctx: &Context, offset: usize) {
    if let Some(selection) = ctx.get_data::<SelectionState>() {
        for index in &mut selection.borrow_mut().deferred_alerts {
            *index += offset;
        }
    }
}

fn drop_source(ctx: &mut Context) {
    if let Some(source) = ctx.remove_data::<Source>() {
        let host = source.1.borrow();
        if (host.reset_limit_exceeded || host.calculation_limit_exceeded)
            && let Some(selection) = ctx.get_data::<SelectionState>()
        {
            selection.borrow_mut().failure = Some("The selected PDF exceeded its script work limit");
        }
    }
}

pub(crate) fn browse(_: &JsValue, _: &[JsValue], key: &FieldKey, ctx: &mut Context) -> JsResult<JsValue> {
    if !primary(ctx) || ctx.get_data::<SelectionState>().is_none() {
        return Err(error("PDF selection requires an interactive document script"));
    }
    let shared = host(ctx)?;
    {
        let h = shared.borrow();
        if h.calculate_depth != 0 || !matches!(h.event_name.as_str(), "Console" | "Mouse Up") {
            return Err(error("PDF selection requires a button or console script"));
        }
    }
    if read(ctx, key)?.kind != crate::FieldType::Text {
        return Err(error("PDF selection requires a text field"));
    }
    let Some(selection) = ctx.get_data::<SelectionState>() else { return Err(error("PDF selector unavailable")) };
    let mut selection = selection.borrow_mut();
    if selection.opened {
        return Err(error("only one source PDF may be opened per script"));
    }
    selection.attempted = true;
    selection.field = None;
    selection.pending = None;
    selection.failure = None;
    match crate::interaction::select_pdf() {
        Ok(Some(pdf)) => {
            selection.field = Some(key.clone());
            selection.pending = Some(pdf);
            Ok(true.into())
        }
        Ok(None) => Ok(false.into()),
        Err(e) => {
            selection.failure = Some("The selected PDF could not be opened");
            Err(e)
        }
    }
}

pub(crate) fn field_path(ctx: &Context, key: &FieldKey) -> Option<JsValue> {
    if !primary(ctx) {
        return None;
    }
    ctx.get_data::<SelectionState>().filter(|sel| sel.borrow().field.as_ref() == Some(key)).map(|_| s(PATH))
}

pub(crate) fn clear_field_path(ctx: &mut Context, key: &FieldKey) {
    if primary(ctx)
        && let Some(selection) = ctx.get_data::<SelectionState>()
        && selection.borrow().field.as_ref() == Some(key)
    {
        selection.borrow_mut().field = None;
    }
}

pub(crate) fn open(path: &str, ctx: &mut Context) -> JsResult<Option<JsValue>> {
    if path != PATH {
        if ctx.get_data::<SelectionState>().is_some_and(|state| state.borrow().attempted) {
            return Err(error("openDoc requires the path of the selected PDF"));
        }
        return Ok(None);
    }
    if host(ctx)?.borrow().calculate_depth != 0 {
        return Err(error("field calculations cannot open the selected PDF"));
    }
    let pdf =
        ctx.get_data::<SelectionState>().and_then(|sel| sel.borrow_mut().pending.take()).ok_or_else(|| error("no selected PDF is available"))?;
    let opened = initialize(&pdf.job, ctx);
    if let Some(selection) = ctx.get_data::<SelectionState>() {
        let mut selection = selection.borrow_mut();
        selection.opened = opened.is_ok();
        if selection.opened {
            selection.source_bytes = Some(pdf.bytes);
        } else {
            selection.failure = Some("The selected PDF's document scripts could not be initialized");
        }
    }
    opened.map(Some)
}

fn initialize(job: &Job, ctx: &mut Context) -> JsResult<JsValue> {
    if crate::run::document_scripts_over_budget(&job.doc_scripts) {
        return Err(error("selected PDF document scripts exceed their budget"));
    }
    let scripts = job
        .doc_scripts
        .iter()
        .enumerate()
        .map(|(i, text)| match crate::run::refuse_document_script(text) {
            Some(why) => Err(error(why)),
            None => Ok((i, text.as_str())),
        })
        .collect::<JsResult<Vec<_>>>()?;
    let realm = ctx.create_realm()?;
    let previous = ctx.enter_realm(realm.clone());
    let destination = ctx.remove_data::<Shared>();
    // During setup the ordinary runner needs the source host in its own slot. Keep the
    // destination marker so any source API that could prompt or schedule work stays disabled.
    ctx.insert_data(Initializing(realm.clone()));
    let out = crate::run::run_in_context(
        ctx,
        &job.script,
        &crate::Event::doc("Open"),
        &job.doc,
        job.fields.clone(),
        crate::run::ScriptSetup {
            doc_scripts: &scripts,
            skipped: &[],
            calculations: &job.calculations,
            initialize: true,
            reset_calls: 0,
            calculation_evaluations: 0,
            calculation_limit_exceeded: false,
            call: None,
        },
        crate::Limits::default(),
    );
    ctx.remove_data::<Initializing>();
    let source = ctx.remove_data::<Shared>();
    let global = ctx.global_object();
    ctx.enter_realm(previous);
    if let Some(destination) = destination {
        ctx.insert_data(*destination);
    }
    if out.execution_refused || out.calculation_limit_exceeded || out.reset_limit_exceeded || out.error.is_some() || !out.doc_errors.is_empty() {
        return Err(error("selected PDF initialization failed"));
    }
    ctx.insert_data(Source(realm, *source.ok_or_else(|| error("selected PDF host unavailable"))?));
    Ok(global.into())
}

struct Initializing(Realm);

pub(crate) fn initializing(ctx: &Context) -> bool {
    ctx.get_data::<Initializing>().is_some_and(|source| &source.0 == ctx.realm())
}

pub(crate) fn source_path(ctx: &Context) -> Option<&'static str> {
    (!primary(ctx) && source_host(ctx).is_ok()).then_some(PATH)
}

fn bounded_text(value: &JsValue, ctx: &mut Context) -> JsResult<String> {
    text_with_budget(value, ctx, 4096, "selected PDF argument is too long")
}

fn add_button(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    source_host(ctx)?;
    let result = add_source_button(&arg(args, 0), ctx);
    if result.is_err() {
        fail_icon_transfer(ctx);
    }
    result
}

fn add_source_button(description: &JsValue, ctx: &mut Context) -> JsResult<JsValue> {
    let options = description.as_object().ok_or_else(|| error("temporary buttons require a field description"))?;
    let name = bounded_text(&options.get(js_string!("cName"), ctx)?, ctx)?;
    let kind = bounded_text(&options.get(js_string!("cFieldType"), ctx)?, ctx)?;
    let page = options.get(js_string!("nPageNum"), ctx)?.to_number(ctx)?;
    let [x1, y1, x2, y2] = crate::document::rect_coordinates(&options.get(js_string!("oCoords"), ctx)?, ctx)?;
    let mut h = source_host(ctx)?.borrow_mut();
    if kind != "button"
        || name.is_empty()
        || page.fract() != 0.0
        || page < 0.0
        || page >= h.doc.num_pages as f64
        || h.fields.iter().any(|f| f.name == name)
    {
        return Err(error("invalid temporary source button"));
    }
    let state = ctx.get_data::<SelectionState>().ok_or_else(|| error("no selected PDF is available"))?;
    let mut state = state.borrow_mut();
    if state.source_buttons.len() >= MAX_TEMP_BUTTONS {
        return Err(error("too many temporary source buttons"));
    }
    let mut field = FieldState::new(&name, FieldType::Button, Vec::new());
    field.pages = vec![page as i32];
    field.rect = Some([x1.min(x2), y1.max(y2), x1.max(x2), y1.min(y2)]);
    h.last_spawned_field += 1;
    field.instance_id = h.last_spawned_field;
    state.source_buttons.insert(field.instance_id);
    append_fields(&mut h, [field]);
    drop(state);
    drop(h);
    Ok(crate::document::field_object(ctx, &name).into())
}

fn append_fields(h: &mut crate::host::Host, fields: impl IntoIterator<Item = FieldState>) {
    let live = Arc::make_mut(&mut h.fields);
    for field in fields {
        let key = crate::host::field_cache_key(&field.name, field.object_id, field.instance_id);
        h.field_keys.insert(key, live.len());
        live.push(field);
    }
}

fn remove_field(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let document = primary(ctx);
    if document {
        crate::globals::standalone_command(ctx)?;
    } else {
        source_host(ctx)?;
    }
    let name = bounded_text(&arg(args, 0), ctx)?;
    let prefix = format!("{name}.");
    let mut h = if document { host(ctx)? } else { source_host(ctx)? }.borrow_mut();
    let matches = |f: &FieldState| f.name == name || f.name.starts_with(&prefix);
    if h.fields.iter().any(matches) {
        if document {
            if h.page_changes.len() >= 100 {
                return Err(error("too many structural changes in one script"));
            }
            h.page_changes.push(crate::templates::Change::RemoveFields { name: name.clone() });
        }
        let fields = h.fields.iter().filter(|f| !matches(f)).cloned().collect();
        crate::templates::fields(&mut h, fields, &Default::default());
    }
    Ok(JsValue::undefined())
}

fn remove_script(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    if primary(ctx) {
        crate::globals::standalone_command(ctx)?;
        let name = bounded_text(&arg(args, 0), ctx)?;
        if !host(ctx)?.borrow_mut().request(crate::Request::RemoveScript(name)) {
            return Err(error("script request limit exceeded"));
        }
        return Ok(JsValue::undefined());
    }
    source_host(ctx)?;
    // The selected realm has already evaluated its libraries. The icon handoff only
    // reads its temporary buttons, so there is no script tree to strip before transfer.
    Ok(JsValue::undefined())
}

fn open_for_sheet(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let path = bounded_text(&arg(args, 1), ctx)?;
    let global = ctx.global_object();
    if !primary(ctx) || path != PATH || !arg(args, 0).as_object().is_some_and(|obj| JsObject::equals(&obj, &global)) {
        return Err(error("character import requires the selected PDF"));
    }
    let source = open(&path, ctx)?.ok_or_else(|| error("no selected PDF is available"))?;
    let globals = global.get(js_string!("global"), ctx)?.as_object().ok_or_else(|| error("document globals are unavailable"))?;
    globals.set(js_string!("docTo"), global, true, ctx)?;
    globals.set(js_string!("docFrom"), source, true, ctx)?;
    if let Some(state) = ctx.get_data::<SelectionState>() {
        state.borrow_mut().sheet_import = true;
    }
    Ok(true.into())
}

fn import_icon_page(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    if !primary(ctx) {
        return Err(error("only the destination may import icon buttons"));
    }
    let result = import_carrier(args, ctx);
    if result.is_err() {
        fail_icon_transfer(ctx);
    }
    result.map(|()| true.into())
}

fn import_carrier(args: &[JsValue], ctx: &mut Context) -> JsResult<()> {
    let path = bounded_text(&arg(args, 1), ctx)?;
    let page = arg(args, 2).to_number(ctx)?;
    if path != PATH || !arg(args, 0).as_object().is_some_and(|obj| JsObject::equals(&obj, &ctx.global_object())) {
        return Err(error("icon import requires the selected PDF"));
    }
    stage_icon_page(page, ctx)
}

fn fail_icon_transfer(ctx: &Context) {
    if let Some(state) = ctx.get_data::<SelectionState>() {
        state.borrow_mut().failure = Some("Could not transfer the selected PDF's icon buttons");
    }
}

fn stage_icon_page(page: f64, ctx: &Context) -> JsResult<()> {
    let state = ctx.get_data::<SelectionState>().ok_or_else(|| error("no selected PDF is available"))?;
    let mut state = state.borrow_mut();
    if state.carrier.is_some() {
        return Err(error("remove the previous temporary icon page first"));
    }
    let source = ctx.get_data::<Source>().ok_or_else(|| error("the selected PDF is closed"))?.1.borrow();
    if page.fract() != 0.0 || page < 0.0 || page >= source.doc.num_pages as f64 {
        return Err(error("invalid source icon page"));
    }
    let mut h = host(ctx)?.borrow_mut();
    if !h.may_change_pages || h.calculate_depth != 0 {
        return Err(error("only a button or console script may transfer icon buttons"));
    }
    let dest_page = h.doc.num_pages;
    let first_button = h.last_spawned_field + 1;
    let mut fields = Vec::new();
    for field in
        source.fields.iter().filter(|f| f.object_id.is_none() && f.pages.contains(&(page as i32)) && state.source_buttons.contains(&f.instance_id))
    {
        let prefix = format!("{}.", field.name);
        if h.fields.iter().any(|f| {
            f.name == field.name || f.name.starts_with(&prefix) || field.name.strip_prefix(&f.name).is_some_and(|suffix| suffix.starts_with('.'))
        }) {
            return Err(error("temporary icon button conflicts with a destination field"));
        }
        let mut copy = FieldState::new(&field.name, FieldType::Button, Vec::new());
        copy.user_name.clone_from(&field.user_name);
        copy.icon = field.icon.map(|id| id | SOURCE_ICON);
        copy.pages = vec![dest_page as i32];
        h.last_spawned_field += 1;
        copy.instance_id = h.last_spawned_field;
        fields.push(copy);
    }
    if fields.is_empty() {
        return Err(error("the selected page has no temporary icon buttons"));
    }
    state.carrier = Some(Carrier { page: dest_page, page_edits: h.page_changes.len(), buttons: first_button..=h.last_spawned_field });
    h.doc.num_pages += 1;
    append_fields(&mut h, fields);
    Ok(())
}

pub(crate) fn delete_carrier(ctx: &Context, h: &mut crate::host::Host, start: usize, end: usize) -> JsResult<bool> {
    if !primary(ctx) {
        return Ok(false);
    }
    let Some(state) = ctx.get_data::<SelectionState>() else { return Ok(false) };
    let mut state = state.borrow_mut();
    let Some(carrier) = &state.carrier else { return Ok(false) };
    if start != carrier.page || end != carrier.page || h.page_changes.len() != carrier.page_edits {
        return Err(error("remove the temporary icon page before editing other pages"));
    }
    let fields = h.fields.iter().filter(|f| f.object_id.is_some() || !carrier.buttons.contains(&f.instance_id)).cloned().collect();
    let calculations_current = h.calculations_current;
    crate::templates::fields(h, fields, &Default::default());
    h.calculations_current = calculations_current;
    h.doc.num_pages -= 1;
    h.doc.page = h.doc.page.min(h.doc.num_pages.saturating_sub(1));
    state.carrier = None;
    Ok(true)
}

pub(crate) fn close(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    if !this.as_object().is_some_and(|obj| JsObject::equals(&obj, &ctx.global_object())) {
        return Err(error("closeDoc requires a document receiver"));
    }
    if primary(ctx) {
        // The sheet ends custom-image import with Save As followed by Close. The
        // viewer can prompt after commit, while the destination stays open for undo.
        if args.is_empty()
            && ctx.get_data::<Source>().is_none()
            && ctx.get_data::<SelectionState>().is_some_and(|state| state.borrow().sheet_import)
            && host(ctx)?.borrow().requests.contains(&crate::Request::SaveAs)
        {
            return Ok(JsValue::undefined());
        }
        return Err(error("scripts cannot close the destination document"));
    }
    if !arg(args, 0).to_boolean() {
        return Err(error("closeDoc requires discarding the selected source PDF"));
    }
    drop_source(ctx);
    Ok(JsValue::undefined())
}

pub(crate) fn install(ctx: &mut Context) -> JsResult<()> {
    for (name, length, callback) in [
        ("closeDoc", 1, close as fn(&JsValue, &[JsValue], &mut Context) -> JsResult<JsValue>),
        ("addField", 1, add_button),
        ("removeField", 1, remove_field),
        ("removeScript", 1, remove_script),
        ("MPMBOpenFile", 3, open_for_sheet),
        ("MPMBImportPage", 3, import_icon_page),
    ] {
        ctx.register_global_builtin_callable(crate::JsString::from(name), length, crate::NativeFunction::from_fn_ptr(callback))?;
    }
    // The sheet checks this flag when its document libraries initialize.
    let interactive_destination = ctx.get_data::<Primary>().is_some() && primary(ctx);
    ctx.register_global_property(js_string!("MPMBImportFunctions_isInstalled"), interactive_destination, crate::Attribute::READONLY)?;
    let position = crate::ObjectInitializer::new(ctx).property(js_string!("iconOnly"), 1, crate::Attribute::READONLY).build();
    ctx.register_global_property(js_string!("position"), position, crate::Attribute::READONLY)?;
    let tag = boa_engine::JsSymbol::to_string_tag();
    ctx.global_object().define_property_or_throw(tag, boa_engine::property::PropertyDescriptor::builder().value(s("Doc")).configurable(true), ctx)?;
    Ok(())
}
