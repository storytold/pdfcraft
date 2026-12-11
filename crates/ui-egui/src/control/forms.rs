//! Direct form requests for the active tab. The engine owns validation, scripts and undo.
use pdfcraft_engine::{Edit, FieldValue, FormField, FormFieldKind as Kind, field_flags};
use serde_json::{Value, json};

use crate::{PdfCraftApp, forms_ui};

fn describe(field: &FormField) -> Value {
    let first = field.value.first();
    let (kind, value) = match field.kind {
        Kind::Text if field.has(field_flags::PASSWORD) => ("password", Value::Null),
        Kind::Text => ("text", json!(first)),
        Kind::CheckBox => ("checkbox", json!(first.is_some())),
        Kind::Radio => ("radio", json!(first.map(|v| field.export_for_state(v)))),
        Kind::Combo => ("combo", json!(first)),
        Kind::List if field.has(field_flags::MULTI_SELECT) => ("list", json!(field.value)),
        Kind::List => ("list", json!(first)),
        Kind::PushButton => ("button", Value::Null),
        Kind::Signature => ("signature", Value::Null),
    };
    let options: Vec<Value> = match field.kind {
        Kind::Radio | Kind::CheckBox => (0..field.widgets.len()).filter_map(|i| field.export_of(i)).map(|v| json!({"value":v, "label":v})).collect(),
        Kind::Combo | Kind::List => field.options.iter().map(|(value, label)| json!({"value":value, "label":label})).collect(),
        _ => Vec::new(),
    };
    json!({"name":field.name, "type":kind, "value":value, "options":options, "read_only":field.read_only(),
           "multiple":field.kind == Kind::List && field.has(field_flags::MULTI_SELECT)})
}

fn parse_value(field: &FormField, input: &Value) -> Result<FieldValue, String> {
    match (field.kind, input) {
        (Kind::Text, Value::String(s)) => Ok(FieldValue::Text(s.clone())),
        (Kind::CheckBox, Value::Bool(b)) => Ok(FieldValue::Check(*b)),
        (Kind::Radio, Value::Null) => Ok(FieldValue::Radio(None)),
        (Kind::Radio, Value::String(s)) => {
            let state = field.state_for_export(s).ok_or("form.set: unknown radio option")?;
            Ok(FieldValue::Radio(Some(state.to_owned())))
        }
        (Kind::Combo | Kind::List, Value::String(s)) => Ok(FieldValue::Choice(if s.is_empty() { vec![] } else { vec![s.clone()] })),
        (Kind::List, Value::Array(values)) if field.has(field_flags::MULTI_SELECT) => {
            let items = values.iter().map(|v| v.as_str().map(str::to_owned).ok_or("form.set: list options must be strings"));
            Ok(FieldValue::Choice(items.collect::<Result<_, _>>()?))
        }
        (Kind::PushButton | Kind::Signature, _) => Err("form.set: buttons and signatures cannot be filled by value".into()),
        _ => Err("form.set: wrong value type for this field (see form.fields)".into()),
    }
}

pub(super) fn fields(app: &PdfCraftApp) -> Result<Value, String> {
    let doc = app.active_ids().and_then(|(_, id)| app.session.get(id)).ok_or("form.fields: no active document")?;
    Ok(json!({"fields":doc.form.iter().map(describe).collect::<Vec<_>>()}))
}

pub(super) fn set(app: &mut PdfCraftApp, ctx: &egui::Context, name: &str, input: &Value) -> Result<Value, String> {
    if app.covers_pages() || app.close_guard.is_some() {
        return Err("form.set: the document is covered by a dialog or prompt".into());
    }
    let (i, id) = app.active_ids().ok_or("form.set: no active document")?;
    let doc = app.session.get(id).ok_or("form.set: no active document")?;
    let mut matches = doc.form.iter().filter(|f| f.name == name);
    let field = matches.next().ok_or("form.set: unknown field name")?;
    if matches.next().is_some() {
        return Err("form.set: more than one field has that name".into());
    }
    let value = parse_value(field, input)?;
    // A calculation can change the focused field too. Refresh an untouched editor without
    // committing someone else's typing or letting a stale draft undo the requested edit.
    let session = &app.views[i].session;
    if session.pending_edit.is_some() {
        return Err("form.set: an edit is pending".into());
    }
    let before = if let Some(focus) = session.forms.focus.as_ref() {
        if focus.name == name && forms_ui::draft_edit(focus, &doc.form).is_some() {
            return Err("form.set: this field has uncommitted typing".into());
        }
        forms_ui::focused_field(focus, &doc.form).map(|f| (forms_ui::draft_text(f), f.value.clone()))
    } else {
        None
    };
    app.try_apply_edit(ctx, Edit::SetFieldValue { name: name.to_owned(), value }).map_err(|e| e.to_string())?;
    if let Some((text, picked)) = before
        && let Some(view) = app.views.get_mut(i).filter(|v| v.id == id)
        && let Some(focus) = view.session.forms.focus.as_mut()
        && let Some(field) = app.session.get(id).and_then(|d| forms_ui::focused_field(focus, &d.form))
    {
        forms_ui::refresh_draft(focus, (&text, &picked), (forms_ui::draft_text(field), &field.value));
    }
    Ok(json!({"set": name}))
}
