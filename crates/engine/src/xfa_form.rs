//! A document's XFA form: laying it out, keeping its datasets and fields in step, and taking it out.

use crate::edit::EditCtx;
use crate::{Document, EditError, FieldValue, XfaLayout, guard, xfa};

/// Lay a dynamic XFA form out (pages and fields) and give its widgets appearances.
pub(crate) fn xfa_layout(doc: &mut pdfcraft_cos::Document) -> Result<XfaLayout, String> {
    let mut report = pdfcraft_xfa::render_into(doc).map_err(|e| e.to_string())?;
    xfa_redraw(doc)?;
    // The form's own values: one its field's font can't draw is drawn with `?` and reported.
    report.warnings.extend(undrawn_field_warnings(doc));
    Ok(report)
}

/// Give the fields of a laid-out XFA form their appearances. A signed signature box keeps the
/// picture its signer's application drew.
pub(crate) fn xfa_redraw(doc: &mut pdfcraft_cos::Document) -> Result<(), String> {
    let signed = |doc: &pdfcraft_cos::Document, f: &pdfcraft_forms::Field| {
        f.kind == pdfcraft_forms::FieldKind::Signature && doc.get(f.obj).as_dict().is_some_and(|d| d.contains(b"V"))
    };
    pdfcraft_forms::redraw_fields(doc, |doc, f| !signed(doc, f)).map_err(|e| e.to_string())
}

/// A warning for each field whose appearance PdfCraft drew with `?` for a character its font
/// can't draw (laying out an XFA form's own values).
pub(crate) fn undrawn_field_warnings(doc: &pdfcraft_cos::Document) -> Vec<String> {
    pdfcraft_forms::undrawn_fields(doc)
        .into_iter()
        .map(|(name, c)| {
            format!("form field {name:?} holds \"{}\" (U+{:04X}), which its font can't draw: it shows ? in its place", c.escape_debug(), u32::from(c))
        })
        .collect()
}

/// The form's fields as the XFA data layer wants them, omitting `skip`.
fn xfa_field_data_except(doc: &pdfcraft_cos::Document, skip: &std::collections::HashSet<pdfcraft_cos::ObjRef>) -> Vec<pdfcraft_xfa::FieldDatum> {
    use pdfcraft_forms::FieldKind as K;
    pdfcraft_forms::fields(doc)
        .into_iter()
        .filter(|f| !skip.contains(&f.obj))
        .map(|f| {
            let data = match f.kind {
                K::Text | K::Combo | K::List => pdfcraft_xfa::FieldData::Text(f.value.join("\n")),
                K::CheckBox => pdfcraft_xfa::FieldData::Check(!f.value.is_empty()),
                K::Radio => pdfcraft_xfa::FieldData::Radio(f.value.first().cloned()),
                K::PushButton | K::Signature => pdfcraft_xfa::FieldData::None,
            };
            pdfcraft_xfa::FieldDatum { obj: f.obj, name: f.name, data }
        })
        .collect()
}

/// The form's fields as the XFA data layer wants them.
pub(crate) fn xfa_field_data(doc: &pdfcraft_cos::Document) -> Vec<pdfcraft_xfa::FieldDatum> {
    xfa_field_data_except(doc, &std::collections::HashSet::new())
}

/// Keep the XFA datasets packet in step with the fields after an edit. Returns what could not
/// be written.
/// `datasets`: the stream this edit already wrote, replaced in place rather than added again
/// (and set to the one written).
/// `tpl`: the form's parsed template when the document has one cached (else it is parsed).
pub(crate) fn xfa_sync_datasets(
    doc: &mut pdfcraft_cos::Document,
    tpl: Option<&pdfcraft_xfa::model::Template>,
    datasets: &mut Option<pdfcraft_cos::ObjRef>,
) -> Result<Vec<String>, String> {
    xfa_sync_datasets_except(doc, tpl, datasets, &std::collections::HashSet::new())
}

/// [`xfa_sync_datasets`], omitting any field objects in `skip` (shared copies that refused the
/// edit's value and must not write their stale value back over it).
pub(crate) fn xfa_sync_datasets_except(
    doc: &mut pdfcraft_cos::Document,
    tpl: Option<&pdfcraft_xfa::model::Template>,
    datasets: &mut Option<pdfcraft_cos::ObjRef>,
    skip: &std::collections::HashSet<pdfcraft_cos::ObjRef>,
) -> Result<Vec<String>, String> {
    let data = xfa_field_data_except(doc, skip);
    let r = pdfcraft_xfa::write_datasets_with(doc, tpl, &data, *datasets).map_err(|e| e.to_string())?;
    if r.stream.is_some() {
        *datasets = r.stream;
    }
    Ok(r.warnings)
}

/// What a document whose form script ran away is told.
pub(crate) const XFA_SCRIPTS_OFF: &str =
    "A script of this form ran too long and was abandoned; the form's scripts are off for this document (reopen it to run them again)";

/// Most XFA warnings kept per document.
const MAX_XFA_WARNINGS: usize = 50;

/// Add `new` to `list` (no repeats, at most [`MAX_XFA_WARNINGS`]).
pub(crate) fn note_warnings(list: &mut Vec<String>, new: &[String]) {
    for w in new {
        if !list.contains(w) && list.len() < MAX_XFA_WARNINGS {
            list.push(w.clone());
        }
    }
}

/// A data file's text: UTF-8 or UTF-16 (by a byte order mark, or how `<` is written), or
/// Latin-1 when its XML declaration says so. `None`: not text at all (FDF); `Err`: an
/// encoding this can't read.
pub(crate) fn decode_data_file(bytes: &[u8]) -> Option<Result<String, String>> {
    if bytes.starts_with(b"%FDF") {
        return None;
    }
    let declared = |text: &str| -> Option<String> {
        let head = text.get(..text.len().min(256))?;
        let decl = head.strip_prefix('\u{feff}').unwrap_or(head).trim_start().strip_prefix("<?xml")?;
        let decl = decl.split_once("?>")?.0;
        let enc = decl.split_once("encoding=")?.1;
        let quote = enc.chars().next()?;
        Some(enc.get(1..)?.split(quote).next()?.trim().to_ascii_lowercase())
    };
    if let Some((text, _)) = pdfcraft_xfa::packets::decode(bytes) {
        match declared(&text).as_deref() {
            None | Some("utf-8" | "utf8" | "utf-16" | "utf-16le" | "utf-16be" | "us-ascii" | "ascii") => return Some(Ok(text)),
            Some("iso-8859-1" | "latin1" | "latin-1" | "windows-1252" | "cp1252") if !bytes.starts_with(&[0xEF, 0xBB, 0xBF]) => {
                // Each byte is the character it names (the 0x80–0x9F block of Windows-1252
                // differs, and is rare in form data).
                return Some(Ok(bytes.iter().map(|b| char::from(*b)).collect()));
            }
            Some(other) => return Some(Err(format!("the data file's encoding {other:?} is not supported (UTF-8, UTF-16 and ISO-8859-1 are)"))),
        }
    }
    // Not valid UTF-8/UTF-16: Latin-1 by declaration, else refused.
    let latin1: String = bytes.iter().map(|b| char::from(*b)).collect();
    match declared(&latin1).as_deref() {
        Some("iso-8859-1" | "latin1" | "latin-1" | "windows-1252" | "cp1252") => Some(Ok(latin1)),
        _ => Some(Err("the data file is not UTF-8, UTF-16 or ISO-8859-1 text".into())),
    }
}

/// The on state a radio group's XFA data `item` selects: the button saving writes `item` for
/// (`/PCOn`, else its `/Opt` entry, else its state; `pdfcraft_xfa::radio_state_for_item`), so a
/// saved selection reopens on the same button; else `item` read as an export value, then as an
/// on-state name ([`pdfcraft_forms::Field::state_for_export`]), as data from elsewhere is; else
/// `item` itself.
fn radio_button(doc: &pdfcraft_cos::Document, f: &pdfcraft_forms::Field, datum: Option<&pdfcraft_xfa::FieldDatum>, item: &str) -> String {
    datum
        .and_then(|d| pdfcraft_xfa::radio_state_for_item(doc, d, item))
        .or_else(|| f.state_for_export(item).map(str::to_owned))
        .unwrap_or_else(|| item.to_owned())
}

/// Take the XFA out of `doc` and note what went with it: the packets, data no field showed,
/// buttons that did nothing but run scripts, and fields whose value differs from the form's
/// data (data PdfCraft could not read into them, now lost).
pub(crate) fn strip_xfa(doc: &mut pdfcraft_cos::Document, cx: &mut EditCtx) -> Result<(), EditError> {
    let fields = pdfcraft_forms::fields(doc);
    let data = xfa_field_data(doc);
    let differ = pdfcraft_xfa::read_values(doc, &data)
        .into_iter()
        .filter(|(name, value)| {
            let Some(f) = fields.iter().find(|f| f.name == *name) else { return false };
            match value {
                pdfcraft_xfa::FieldData::Text(t) => f.value.join("\n") != *t && !t.trim().is_empty(),
                pdfcraft_xfa::FieldData::Check(on) => f.value.is_empty() == *on,
                // The field holds an on-state name; the data names a button by its item. They agree
                // when the data holds what saving writes (`/PCOn`, the `/Opt` entry or the state
                // name), or names the same button as opening reads it ([`radio_button`]).
                pdfcraft_xfa::FieldData::Radio(sel) => {
                    let state = f.value.first().map(String::as_str);
                    let datum = data.iter().find(|d| d.name == *name);
                    let same_button = sel.as_deref().map(|s| radio_button(doc, f, datum, s)).as_deref() == state;
                    let written = datum.map(|d| pdfcraft_xfa::radio_dataset_value(doc, d, &f.value.first().cloned()));
                    !same_button && written.as_deref() != Some(sel.as_deref().unwrap_or_default())
                }
                pdfcraft_xfa::FieldData::None => false,
            }
        })
        .count();
    let r = pdfcraft_xfa::strip(doc).map_err(|e| EditError::Write(e.to_string()))?;
    cx.xfa_removed.extend(r.notes());
    if differ > 0 {
        cx.xfa_removed.push(format!(
            "{differ} field(s) held a value other than the form's XFA data (data PdfCraft could not read into them); the data's version is gone"
        ));
    }
    Ok(())
}

/// Keep the document's XFA state in step with its file after an edit: a script may have laid
/// the form out again (rows added, subforms shown), an edit may have taken the XFA out
/// (flattened, or made static), or an undo put it back.
pub(crate) fn sync_xfa_state(doc: &mut Document) {
    let Some(cos) = doc.editor.as_ref().map(|e| &e.cos) else { return };
    match pdfcraft_xfa::existing_layout(cos) {
        Some(report) => {
            if doc.xfa.is_none() {
                // Back after an undo: the XFA's own warnings apply again, the strip's don't.
                doc.xfa_warnings.retain(|w| !w.starts_with(XFA_REMOVED_PREFIX));
                if doc.xfa_template.is_none() && !doc.xfa_scripts_off {
                    doc.xfa_template = xfa::template(cos);
                }
            }
            doc.xfa = Some(report);
        }
        None => {
            doc.xfa = None;
            doc.xfa_template = None;
            doc.xfa_shared_template = None;
            // Only what the strip said stays (the XFA's own warnings no longer apply).
            doc.xfa_warnings.retain(|w| w.starts_with(XFA_REMOVED_PREFIX));
        }
    }
}

/// How the warnings of a strip start, so they can be told from the XFA's own.
pub(crate) const XFA_REMOVED_PREFIX: &str = "XFA removed: ";

/// Is this an XFA data file (an XDP, a datasets document, a data element or a data document),
/// rather than XFDF, Acrobat's `<fields>` XML or a table? By its root element.
pub(crate) fn is_xfa_data_file(text: &str) -> bool {
    let text = text.get(..text.len().min(65_536)).unwrap_or(text);
    let mut rest = text.trim_start_matches('\u{feff}').trim_start();
    // Past the XML declaration, comments and processing instructions.
    let mut guard = 0;
    while guard < 100 {
        guard += 1;
        if let Some(r) = rest.strip_prefix("<?") {
            rest = r.split_once("?>").map_or("", |(_, r)| r).trim_start();
        } else if let Some(r) = rest.strip_prefix("<!--") {
            rest = r.split_once("-->").map_or("", |(_, r)| r).trim_start();
        } else if let Some(r) = rest.strip_prefix("<!") {
            rest = r.split_once('>').map_or("", |(_, r)| r).trim_start();
        } else {
            break;
        }
    }
    let Some(tag) = rest.strip_prefix('<') else { return false };
    let name = tag.split(|c: char| c.is_whitespace() || c == '>' || c == '/').next().unwrap_or("");
    let local = name.rsplit(':').next().unwrap_or(name);
    !local.is_empty() && !matches!(local, "xfdf" | "fields" | "html" | "body")
}

/// The content type a picture is saved under, from its bytes: the kinds a laid-out form shows.
pub(crate) fn image_content_type(bytes: &[u8]) -> Option<&'static str> {
    match pdfcraft_xfa::image::kind(bytes)? {
        pdfcraft_xfa::image::Kind::Jpeg => Some("image/jpeg"),
        pdfcraft_xfa::image::Kind::Png => Some("image/png"),
        pdfcraft_xfa::image::Kind::Gif => Some("image/gif"),
        pdfcraft_xfa::image::Kind::Bmp => Some("image/bmp"),
        pdfcraft_xfa::image::Kind::Tiff => Some("image/tiff"),
    }
}

/// After an import replaced the XFA data: a laid-out form is laid out again from it, then its
/// calculations run, and the fields take the data's values.
pub(crate) fn xfa_after_import(doc: &mut pdfcraft_cos::Document, cx: &mut EditCtx) -> Result<(), EditError> {
    if let Some(tpl) = cx.xfa.clone() {
        let highlight = cx.highlight();
        let mut run = xfa::XfaRun {
            page_count: cx.pages,
            out: &mut cx.xfa_out,
            datasets: cx.xfa_datasets,
            ran_away: false,
            highlight,
            time_scale: cx.xfa_time_scale,
            answers: Default::default(),
            relaid: false,
            instances_removed: &mut cx.xfa_instances_removed,
        };
        let r = guard(|| xfa::on_data_replaced(doc, &tpl, &mut run))
            .unwrap_or_else(|m| Err(format!("laying the form out again failed unexpectedly ({m})")));
        cx.xfa_datasets = run.datasets;
        cx.xfa_ran_away |= run.ran_away;
        // The next XFA run of a batch starts from the page count this one left.
        cx.pages = run.page_count;
        cx.xfa_relaid |= run.relaid;
        // The next edit of a batch reads the highlight this one's scripts set.
        let on = run.highlight;
        cx.set_highlight(on);
        if let Err(e) = r {
            cx.xfa_out.errors.push(e);
        }
    }
    let taken = xfa_values_from_datasets(doc, false).map_err(EditError::Write)?;
    if !taken.is_empty() {
        cx.xfa_out.console.push(format!("{} field value(s) taken from the imported data", taken.len()));
    }
    // Not laid out again (a static form, or scripts off): fields the data no longer holds are
    // emptied, so the data replaced is the data shown.
    if cx.xfa.is_none() {
        let tpl = pdfcraft_xfa::template_of(doc).ok();
        let DataTakers { editable, by_object, withheld } = data_takers(doc, tpl.as_ref(), xfa_field_data(doc));
        let apart: std::collections::HashSet<pdfcraft_cos::ObjRef> = by_object.iter().chain(&withheld).map(|f| f.obj).collect();
        let given_names: std::collections::HashSet<String> =
            pdfcraft_xfa::read_values_with(doc, tpl.as_ref(), &editable).into_iter().map(|(name, _)| name).collect();
        let given_objects: std::collections::HashSet<pdfcraft_cos::ObjRef> =
            pdfcraft_xfa::read_field_values_with(doc, tpl.as_ref(), &by_object).into_iter().map(|(obj, _)| obj).collect();
        let mut emptied = Vec::new();
        for f in pdfcraft_forms::fields(doc) {
            let is_apart = apart.contains(&f.obj);
            let has_data = if is_apart { given_objects.contains(&f.obj) } else { given_names.contains(&f.name) };
            if has_data || f.value.is_empty() {
                continue;
            }
            use pdfcraft_forms::FieldKind as K;
            let empty = match f.kind {
                K::Text => FieldValue::Text(String::new()),
                K::CheckBox => FieldValue::Check(false),
                K::Radio => FieldValue::Radio(None),
                K::Combo | K::List => FieldValue::Choice(Vec::new()),
                K::PushButton | K::Signature => continue,
            };
            if is_apart {
                emptied.push((f.obj, empty));
            } else if let Err(e) = pdfcraft_forms::set_value(doc, &f.name, &empty) {
                cx.xfa_out.errors.push(format!("{}: not emptied by the import: {e}", f.name));
            }
        }
        set_bound_values(doc, emptied).map_err(EditError::Write)?;
    }
    Ok(())
}

/// Bring the data up to date with the values an earlier version saved elsewhere than they are read
/// ([`pdfcraft_xfa::update_earlier_data`]).
pub(crate) fn xfa_update_earlier_data(
    doc: &mut pdfcraft_cos::Document,
    tpl: &pdfcraft_xfa::model::Template,
) -> Result<pdfcraft_xfa::DatasetsWrite, String> {
    pdfcraft_xfa::update_earlier_data(doc, tpl, xfa_field_data).map_err(|e| e.to_string())
}

/// Give the fields the values the XFA datasets hold (a form filled in another viewer). Returns
/// the names of the fields that changed. `opening`: the data is the file's own, not imported.
pub(crate) fn xfa_values_from_datasets(doc: &mut pdfcraft_cos::Document, opening: bool) -> Result<Vec<String>, String> {
    let tpl = pdfcraft_xfa::template_of(doc).ok();
    // Opening a file changes none of its data: what an earlier version saved elsewhere is brought
    // up to date in a copy.
    let mut read = std::borrow::Cow::Borrowed(&*doc);
    if let Some(tpl) = tpl.as_ref().filter(|_| opening) {
        xfa_update_earlier_data(read.to_mut(), tpl)?;
    }
    let takers = data_takers(&read, tpl.as_ref(), xfa_field_data(doc));
    let updates = xfa_updates_from_datasets(&read, tpl.as_ref(), &takers.editable);
    let object_updates = xfa_updates_for_objects(&read, tpl.as_ref(), &takers.by_object);
    // All at once: one by one, each value would read the whole form again, which took minutes
    // on a form with thousands of fields.
    let Ok(results) = pdfcraft_forms::set_values(doc, &updates) else { return Ok(Vec::new()) };
    let mut taken: Vec<String> = updates.into_iter().zip(results).filter(|(_, r)| r.is_ok()).map(|((name, _), _)| name).collect();
    taken.extend(set_bound_values(doc, object_updates)?);
    Ok(taken)
}

/// The fields of a form, by how they take the values of its data.
#[derive(Default)]
struct DataTakers {
    /// As an edit would give them, by name.
    editable: Vec<pdfcraft_xfa::FieldDatum>,
    /// Each by its object, bound to a global value: read-only fields, which refuse an edit, and
    /// passwords, whose name another field may have too.
    by_object: Vec<pdfcraft_xfa::FieldDatum>,
    /// Not at all: bound to the global value of a password, without being one.
    withheld: Vec<pdfcraft_xfa::FieldDatum>,
}

/// Sort the fields of `data` by how they take its values ([`DataTakers`]).
fn data_takers(doc: &pdfcraft_cos::Document, tpl: Option<&pdfcraft_xfa::model::Template>, data: Vec<pdfcraft_xfa::FieldDatum>) -> DataTakers {
    let Some(tpl) = tpl.filter(|t| !t.global_names.is_empty()) else { return DataTakers { editable: data, ..Default::default() } };
    let bound_data = global_data(doc, tpl);
    let passwords = password_objects(doc);
    let read_only: std::collections::HashSet<pdfcraft_cos::ObjRef> =
        pdfcraft_forms::fields(doc).into_iter().filter(pdfcraft_forms::Field::read_only).map(|f| f.obj).collect();
    // Finding a node takes a search of the template: only where it can matter.
    let may_matter = |f: &pdfcraft_xfa::FieldDatum| !passwords.is_empty() || read_only.contains(&f.obj);
    let nodes: Vec<Option<pdfcraft_xfa::DataPath>> =
        data.iter().map(|f| may_matter(f).then(|| global_node(doc, tpl, bound_data.as_ref(), f)).flatten()).collect();
    let secret: std::collections::HashSet<pdfcraft_xfa::DataPath> =
        data.iter().zip(&nodes).filter(|(f, _)| passwords.contains(&f.obj)).filter_map(|(_, node)| node.clone()).collect();
    let mut takers = DataTakers::default();
    for (f, node) in data.into_iter().zip(nodes) {
        let taker = match node {
            Some(node) if secret.contains(&node) && !passwords.contains(&f.obj) => &mut takers.withheld,
            Some(_) if passwords.contains(&f.obj) || read_only.contains(&f.obj) => &mut takers.by_object,
            _ => &mut takers.editable,
        };
        taker.push(f);
    }
    takers
}

/// The node of the global value the field `f` is bound to, if it is.
fn global_node(
    doc: &pdfcraft_cos::Document,
    tpl: &pdfcraft_xfa::model::Template,
    bound_data: Option<&pdfcraft_xfa::DataNode>,
    f: &pdfcraft_xfa::FieldDatum,
) -> Option<pdfcraft_xfa::DataPath> {
    let som = field_som(doc, f.obj, &f.name);
    pdfcraft_xfa::som_to_path(&som).last().filter(|(name, _)| tpl.global_names.contains_key(name))?;
    Some(pdfcraft_xfa::bound_path(tpl, bound_data, &som)).filter(|path| pdfcraft_xfa::is_global_node(tpl, path))
}

/// Give field objects the values of the data nodes they are bound to, as a script's change: a
/// read-only field takes them too. Returns the names of those that did.
fn set_bound_values(doc: &mut pdfcraft_cos::Document, values: Vec<(pdfcraft_cos::ObjRef, FieldValue)>) -> Result<Vec<String>, String> {
    if values.is_empty() {
        return Ok(Vec::new());
    }
    let fields = pdfcraft_forms::fields(doc);
    let by_obj: std::collections::HashMap<pdfcraft_cos::ObjRef, &pdfcraft_forms::Field> = fields.iter().map(|f| (f.obj, f)).collect();
    let changes: Vec<pdfcraft_forms::FieldChange> = values.iter().filter_map(|(obj, value)| bound_change(by_obj.get(obj)?, value)).collect();
    let results = pdfcraft_forms::apply_script_changes_each(doc, &changes, &mut pdfcraft_forms::NoScripts).map_err(|e| e.to_string())?;
    Ok(changes.into_iter().zip(results).filter(|(_, r)| r.is_ok()).map(|(c, _)| c.name).collect())
}

/// The values of the form's fields by SOM path, for [`restore_values`].
pub(crate) fn values_by_som(doc: &pdfcraft_cos::Document) -> std::collections::HashMap<String, Vec<String>> {
    pdfcraft_forms::fields(doc).into_iter().map(|f| (field_som(doc, f.obj, &f.name), f.value)).collect()
}

/// Give the fields of a form laid out again the `values` they had where the data gave others.
/// Returns a warning for each field that no longer takes its value.
pub(crate) fn restore_values(
    doc: &mut pdfcraft_cos::Document,
    values: &std::collections::HashMap<String, Vec<String>>,
) -> Result<Vec<String>, String> {
    if values.is_empty() {
        return Ok(Vec::new());
    }
    let changes: Vec<pdfcraft_forms::FieldChange> = pdfcraft_forms::fields(doc)
        .into_iter()
        .filter_map(|f| {
            let value = values.get(&field_som(doc, f.obj, &f.name)).filter(|value| **value != f.value)?.clone();
            Some(pdfcraft_forms::FieldChange { name: f.name, object: Some(f.obj), value: Some(value), bound: true, ..Default::default() })
        })
        .collect();
    let results = pdfcraft_forms::apply_script_changes_each(doc, &changes, &mut pdfcraft_forms::NoScripts).map_err(|e| e.to_string())?;
    let refused = |(change, result): (&pdfcraft_forms::FieldChange, Result<_, pdfcraft_forms::FormError>)| {
        result.err().map(|e| format!("{}: its value was lost when the form was laid out again: {e}", change.name))
    };
    Ok(changes.iter().zip(results).filter_map(refused).collect())
}

/// The change that gives `field` the `value` of its data node, whether it is read-only or not.
fn bound_change(field: &pdfcraft_forms::Field, value: &FieldValue) -> Option<pdfcraft_forms::FieldChange> {
    let on_state = || field.widgets.iter().find_map(|w| w.on_state.clone()).unwrap_or_else(|| "1".into());
    let value = match value {
        FieldValue::Text(t) => vec![t.clone()],
        FieldValue::Choice(v) => v.clone(),
        FieldValue::Radio(v) => v.clone().into_iter().collect(),
        FieldValue::Check(true) => vec![on_state()],
        FieldValue::Check(false) => Vec::new(),
        // The datasets give only the values above.
        FieldValue::Widget(_) | FieldValue::ChoiceIndices(_) => return None,
    };
    Some(pdfcraft_forms::FieldChange { name: field.name.clone(), object: Some(field.obj), value: Some(value), bound: true, ..Default::default() })
}

/// The values the datasets give the fields of `data` that differ from what they hold, each in
/// the field's own terms: a date in its display pattern, a list's saved values, a radio group's
/// on state, a check box's state. `tpl`: the form's parsed template (`None` parses it).
pub(crate) fn xfa_updates_from_datasets(
    doc: &pdfcraft_cos::Document,
    tpl: Option<&pdfcraft_xfa::model::Template>,
    data: &[pdfcraft_xfa::FieldDatum],
) -> Vec<(String, FieldValue)> {
    xfa_updates(doc, tpl, data, false).into_iter().map(|(name, _, v)| (name, v)).collect()
}

/// [`xfa_updates_from_datasets`] for the field objects of `data` themselves, each given with its
/// object: a field is compared with the data as its own, even when another field has its name.
fn xfa_updates_for_objects(
    doc: &pdfcraft_cos::Document,
    tpl: Option<&pdfcraft_xfa::model::Template>,
    data: &[pdfcraft_xfa::FieldDatum],
) -> Vec<(pdfcraft_cos::ObjRef, FieldValue)> {
    xfa_updates(doc, tpl, data, true).into_iter().map(|(_, obj, v)| (obj, v)).collect()
}

/// `by_object`: each datum is read against its own field; else against the first field of its
/// name, as a lookup by name finds it (what an import sets).
fn xfa_updates(
    doc: &pdfcraft_cos::Document,
    tpl: Option<&pdfcraft_xfa::model::Template>,
    data: &[pdfcraft_xfa::FieldDatum],
    by_object: bool,
) -> Vec<(String, pdfcraft_cos::ObjRef, FieldValue)> {
    let fields = pdfcraft_forms::fields(doc);
    // The first field of each name, as a lookup by name would find it.
    let mut by_name = std::collections::HashMap::new();
    let mut by_obj = std::collections::HashMap::new();
    for f in &fields {
        by_name.entry(f.name.as_str()).or_insert(f);
        by_obj.insert(f.obj, f);
    }
    let datum_of: std::collections::HashMap<pdfcraft_cos::ObjRef, &pdfcraft_xfa::FieldDatum> = data.iter().map(|d| (d.obj, d)).collect();
    let mut updates = Vec::new();
    for (obj, value) in pdfcraft_xfa::read_field_values_with(doc, tpl, data) {
        let Some(datum) = datum_of.get(&obj).copied() else { continue };
        let name = datum.name.clone();
        let found = if by_object { by_obj.get(&obj) } else { by_name.get(name.as_str()) };
        let Some(f) = found else { continue };
        let new = match value {
            pdfcraft_xfa::FieldData::Text(t) if matches!(f.kind, pdfcraft_forms::FieldKind::Combo | pdfcraft_forms::FieldKind::List) => {
                // Saved values, one per line for a multi-select list; shown text stands for
                // its saved value (an older viewer may have written it). Empty data means no
                // selection, distinct from a selected option whose export value is empty.
                // An export value is taken before shown text, whichever option comes first.
                let saved = |v: &str| {
                    f.options
                        .iter()
                        .find(|(e, _)| e == v)
                        .or_else(|| f.options.iter().find(|(_, s)| s == v))
                        .map_or(v.to_string(), |(e, _)| e.clone())
                };
                let picked: Vec<String> = if f.has(pdfcraft_forms::flags::MULTI_SELECT) {
                    t.lines().map(str::trim).filter(|l| !l.is_empty()).map(saved).collect()
                } else {
                    let v = t.trim();
                    if v.is_empty() { if f.value.len() == 1 && f.value[0].is_empty() { f.value.clone() } else { Vec::new() } } else { vec![saved(v)] }
                };
                (f.value != picked).then_some(FieldValue::Choice(picked))
            }
            pdfcraft_xfa::FieldData::Text(t) => (f.value.join("\n") != t).then_some(FieldValue::Text(t)),
            pdfcraft_xfa::FieldData::Check(on) => (f.value.is_empty() == on).then_some(FieldValue::Check(on)),
            // The data holds the item; the field takes the on state of the button saving writes it
            // for ([`radio_button`]), which with `/Opt` may be a position (`1` is the state `/0`).
            pdfcraft_xfa::FieldData::Radio(sel) => {
                let datum = if by_object { Some(datum) } else { data.iter().find(|d| d.name == name) };
                let state = sel.map(|v| radio_button(doc, f, datum, &v));
                (f.value.first() != state.as_ref()).then_some(FieldValue::Radio(state))
            }
            pdfcraft_xfa::FieldData::None => None,
        };
        if let Some(v) = new {
            updates.push((name, obj, v));
        }
    }
    updates
}

/// The text fields with the Password flag.
fn password_objects(doc: &pdfcraft_cos::Document) -> std::collections::HashSet<pdfcraft_cos::ObjRef> {
    let is_password = |f: &pdfcraft_forms::Field| f.kind == pdfcraft_forms::FieldKind::Text && f.has(pdfcraft_forms::flags::PASSWORD);
    pdfcraft_forms::fields(doc).into_iter().filter(is_password).map(|f| f.obj).collect()
}

/// The SOM path of a field object: its `/PCSom` when PdfCraft generated it, else `name`.
fn field_som(doc: &pdfcraft_cos::Document, obj: pdfcraft_cos::ObjRef, name: &str) -> String {
    doc.get(obj)
        .as_dict()
        .and_then(|d| d.get(pdfcraft_xfa::SOM_KEY).map(|o| doc.resolve(o)))
        .and_then(|o| o.as_string().map(|s| s.to_text()))
        .unwrap_or_else(|| name.to_string())
}

/// A picture chosen for an image field: its file, and the image and size its icon draws.
pub(crate) struct XfaPicture<'a> {
    pub(crate) content_type: &'a str,
    pub(crate) bytes: &'a [u8],
    pub(crate) icon: pdfcraft_cos::ObjRef,
    pub(crate) size: (u32, u32),
}

/// Keep the picture of the image field `name` (`object`: that one, else the first so named) in
/// the data, and show it in the fields that share it.
pub(crate) fn share_xfa_picture(
    doc: &mut pdfcraft_cos::Document,
    cx: &mut EditCtx,
    name: &str,
    object: Option<pdfcraft_cos::ObjRef>,
    picture: &XfaPicture<'_>,
) -> Result<(), EditError> {
    let chosen = object.or_else(|| pdfcraft_forms::fields(doc).into_iter().find(|f| f.name == name).map(|f| f.obj));
    let som = chosen.map_or_else(|| name.to_string(), |object| field_som(doc, object, name));
    let tpl = cx.xfa.clone().or_else(|| cx.xfa_bindings.clone());
    let path = match tpl.as_deref() {
        Some(tpl) => pdfcraft_xfa::bound_path(tpl, pdfcraft_xfa::datasets_of(doc).as_ref(), &som),
        None => pdfcraft_xfa::som_to_path(&som),
    };
    write_xfa_picture(doc, cx, name, &path, picture)?;
    for (copy, object) in tpl.map(|tpl| shared_image_fields(doc, &tpl, &som, &path)).unwrap_or_default() {
        pdfcraft_forms::set_button_icon_target(doc, &copy, Some(object), picture.icon, picture.size)?;
    }
    Ok(())
}

/// Write the picture of the image field `name` into its data node at `path`.
fn write_xfa_picture(
    doc: &mut pdfcraft_cos::Document,
    cx: &mut EditCtx,
    name: &str,
    path: &pdfcraft_xfa::DataPath,
    picture: &XfaPicture<'_>,
) -> Result<(), EditError> {
    let report = pdfcraft_xfa::write_data_image(doc, path, picture.content_type, picture.bytes, cx.xfa_datasets)
        .map_err(|e| EditError::Write(e.to_string()))?;
    if !report.written && report.warnings.is_empty() {
        return Err(EditError::Write(format!("{name}: the picture could not be written into the form's data")));
    }
    cx.xfa_picture_chosen |= report.written;
    cx.xfa_datasets = report.stream.or(cx.xfa_datasets);
    cx.xfa_out.errors.extend(report.warnings);
    Ok(())
}

/// The image fields that show the picture at `path`, which the one at `som` shares with them.
fn shared_image_fields(
    doc: &pdfcraft_cos::Document,
    tpl: &pdfcraft_xfa::model::Template,
    som: &str,
    path: &pdfcraft_xfa::DataPath,
) -> Vec<(String, pdfcraft_cos::ObjRef)> {
    let Some(bind) = pdfcraft_xfa::shared_bind_at(tpl, som, path) else { return Vec::new() };
    let data = pdfcraft_xfa::datasets_of(doc);
    let shares = |field: &pdfcraft_forms::Field| {
        let som = field_som(doc, field.obj, &field.name);
        pdfcraft_xfa::bound_path(tpl, data.as_ref(), &som) == *path && pdfcraft_xfa::shared_bind_at(tpl, &som, path).as_ref() == Some(&bind)
    };
    let is_image = |field: &pdfcraft_forms::Field| field.button == Some(pdfcraft_forms::af::ButtonAction::ImportIcon);
    pdfcraft_forms::fields(doc).into_iter().filter(|field| is_image(field) && shares(field)).map(|field| (field.name, field.obj)).collect()
}

/// The data that says which node each global field binds to ([`pdfcraft_xfa::bound_path`]);
/// not read for a form without one.
pub(crate) fn global_data(doc: &pdfcraft_cos::Document, tpl: &pdfcraft_xfa::model::Template) -> Option<pdfcraft_xfa::DataNode> {
    (!tpl.global_names.is_empty()).then(|| pdfcraft_xfa::datasets_of(doc)).flatten()
}

/// Shared-node field objects whose value was neither written by this edit nor changed from
/// `before`: omitting them when writing all fields back keeps an earlier accepted value
/// authoritative even if another copy holds a stale value (e.g. a copy that refused a choice).
pub(crate) fn unchanged_shared_copies(
    doc: &pdfcraft_cos::Document,
    tpl: &pdfcraft_xfa::model::Template,
    before: &[pdfcraft_forms::Field],
    written: &[WrittenField],
) -> std::collections::HashSet<pdfcraft_cos::ObjRef> {
    use std::collections::{HashMap, HashSet};
    if !pdfcraft_xfa::has_shared_bindings(tpl) {
        return HashSet::new();
    }
    let bound_data = global_data(doc, tpl);
    let fields = pdfcraft_forms::fields(doc);
    let written_objs = written_objects(&fields, written);
    let mut path_counts: HashMap<pdfcraft_xfa::DataPath, usize> = HashMap::new();
    let soms: Vec<(&pdfcraft_forms::Field, String)> = fields
        .iter()
        .filter(|f| !matches!(f.kind, pdfcraft_forms::FieldKind::PushButton | pdfcraft_forms::FieldKind::Signature))
        .map(|f| (f, field_som(doc, f.obj, &f.name)))
        .collect();
    let mut name_counts: HashMap<&str, usize> = HashMap::new();
    soms.iter().for_each(|(_, som)| *name_counts.entry(pdfcraft_xfa::som_name(som)).or_insert(0) += 1);
    // Copies have one name: only fields whose name others have are looked up in the data.
    let entries: Vec<(&pdfcraft_forms::Field, &str, pdfcraft_xfa::DataPath)> = soms
        .iter()
        .map(|(f, som)| (*f, som.as_str()))
        .filter(|(_, som)| name_counts.get(pdfcraft_xfa::som_name(som)).copied().unwrap_or(0) >= 2)
        .filter_map(|(f, som)| {
            let path = pdfcraft_xfa::bound_path(tpl, bound_data.as_ref(), som);
            if path.is_empty() {
                return None;
            }
            *path_counts.entry(path.clone()).or_insert(0) += 1;
            Some((f, som, path))
        })
        .collect();
    // Only fields whose data path others have are looked up in the template; they are copies when
    // their binds name the same node too.
    let mut node_counts: HashMap<(pdfcraft_xfa::DataPath, Option<String>), usize> = HashMap::new();
    let nodes: Vec<(&pdfcraft_forms::Field, (pdfcraft_xfa::DataPath, Option<String>))> = entries
        .into_iter()
        .filter(|(_, _, path)| path_counts.get(path).copied().unwrap_or(0) >= 2)
        .filter_map(|(f, som, path)| {
            let bind = pdfcraft_xfa::shared_bind_at(tpl, som, &path)?;
            let key = (path, bind);
            *node_counts.entry(key.clone()).or_insert(0) += 1;
            Some((f, key))
        })
        .collect();
    let before_by_obj: HashMap<pdfcraft_cos::ObjRef, &pdfcraft_forms::Field> = before.iter().map(|f| (f.obj, f)).collect();
    nodes
        .into_iter()
        .filter(|(f, key)| {
            node_counts.get(key).copied().unwrap_or(0) >= 2
                && !written_objs.contains(&f.obj)
                && before_by_obj.get(&f.obj).is_some_and(|p| p.name == f.name && p.value == f.value && p.selected == f.selected)
        })
        .map(|(f, _)| f.obj)
        .collect()
}

/// A field an edit gave a value: its name, and its object when the edit named one (a script
/// change can); else the first field of that name, as a lookup by name finds it.
pub(crate) type WrittenField = (String, Option<pdfcraft_cos::ObjRef>);

/// The field object each of `written` names.
fn written_objects(fields: &[pdfcraft_forms::Field], written: &[WrittenField]) -> std::collections::HashSet<pdfcraft_cos::ObjRef> {
    let mut first: std::collections::HashMap<&str, pdfcraft_cos::ObjRef> = std::collections::HashMap::new();
    for f in fields {
        first.entry(f.name.as_str()).or_insert(f.obj);
    }
    written.iter().filter_map(|(name, obj)| obj.or_else(|| first.get(name.as_str()).copied())).collect()
}

/// What [`xfa_share_bound_values`] reported and which copies could not take the new value.
#[derive(Default)]
pub(crate) struct SharedWrite {
    pub(crate) warnings: Vec<String>,
    /// Copies whose field rejected the shared value; skipped when writing all fields back so their
    /// old value does not overwrite the data.
    pub(crate) skipped: std::collections::HashSet<pdfcraft_cos::ObjRef>,
}

/// Give every copy of a field that shares its data node (`match="global"`, as on each page a
/// master page lays out, or in several subforms) the value the edit gave one of them. `changed`:
/// the fields the edit gave values, in order, each by name and by object when the edit named one.
/// XFA 3.3 p. 87: a change to one bound field goes to the data node, and from there to every
/// other field bound to it. So the value the edit gave goes into that node, and each other copy
/// takes it from there, through its own picture, items or states. Copies are the fields bound to
/// the same data node whose binds carry the same data reference
/// ([`pdfcraft_xfa::shared_bind_at`]); references are not resolved.
///
/// Without this, the other copies kept their old value, and the write of every field's value
/// into the data that follows let an unchanged copy put the old value back over the edit (#5485).
/// Within one edit, the last copy given a value wins. Read-only copies show the value too and
/// stay read-only; their own scripts don't run (the data changed, not the field).
///
/// Copies take the value whatever their own input limit (`maxChars`): it limits typing into
/// that copy, not the data it shows. Returns what could not be written into the data or onto a
/// copy; the copies of a node not written keep the value it holds, and a refusing copy is noted in
/// [`SharedWrite::skipped`] so the edit keeps the accepted value.
pub(crate) fn xfa_share_bound_values(
    doc: &mut pdfcraft_cos::Document,
    tpl: &pdfcraft_xfa::model::Template,
    changed: &[WrittenField],
    datasets: &mut Option<pdfcraft_cos::ObjRef>,
) -> Result<SharedWrite, String> {
    use std::collections::{HashMap, HashSet};
    /// A data node a field shares: its data path, the data reference of its bind, and whether the
    /// field is a password, which only other passwords take.
    type Node = (pdfcraft_xfa::DataPath, Option<String>, bool);
    if changed.is_empty() || !pdfcraft_xfa::has_shared_bindings(tpl) {
        return Ok(SharedWrite::default());
    }
    let mut bound_data = global_data(doc, tpl);
    let data = xfa_field_data(doc);
    let passwords = password_objects(doc);
    // The data node a field shares with others, if it does (buttons and signatures hold no value).
    let shared_node = |f: &pdfcraft_xfa::FieldDatum, bound_data: Option<&pdfcraft_xfa::DataNode>| -> Option<Node> {
        if matches!(f.data, pdfcraft_xfa::FieldData::None) {
            return None;
        }
        let som = field_som(doc, f.obj, &f.name);
        let path = pdfcraft_xfa::bound_path(tpl, bound_data, &som);
        let bind = pdfcraft_xfa::shared_bind_at(tpl, &som, &path)?;
        (!path.is_empty()).then_some((path, bind, passwords.contains(&f.obj)))
    };
    // The field of each object, and the first field of each name as a lookup by name finds it.
    let mut by_name: HashMap<&str, &pdfcraft_xfa::FieldDatum> = HashMap::new();
    let mut by_obj: HashMap<pdfcraft_cos::ObjRef, &pdfcraft_xfa::FieldDatum> = HashMap::new();
    for f in &data {
        by_name.entry(f.name.as_str()).or_insert(f);
        by_obj.insert(f.obj, f);
    }
    // The fields the edit changed that share a node: the last edit to each node wins.
    let mut winners: Vec<pdfcraft_xfa::FieldDatum> = Vec::new();
    let mut winner_nodes: Vec<(Node, pdfcraft_cos::ObjRef)> = Vec::new();
    let mut nodes: HashSet<Node> = HashSet::new();
    let mut edited: Vec<(Node, &pdfcraft_xfa::FieldDatum)> = Vec::new();
    for (name, obj) in changed.iter().rev() {
        let found = match obj {
            Some(obj) => by_obj.get(obj).copied().filter(|f| f.name == *name),
            None => by_name.get(name.as_str()).copied(),
        };
        let Some(f) = found else { continue };
        let Some(node) = shared_node(f, bound_data.as_ref()) else { continue };
        edited.push((node, f));
    }
    // In a choice of check boxes the one turned on wins, whatever others were turned off after it.
    edited.sort_by_key(|((path, ..), f)| f.data == pdfcraft_xfa::FieldData::Check(false) && pdfcraft_xfa::is_choice(tpl, path));
    for (node, f) in edited {
        if nodes.insert(node.clone()) {
            winner_nodes.push((node, f.obj));
            winners.push(f.clone());
        }
    }
    if winners.is_empty() {
        return Ok(SharedWrite::default());
    }
    // A value may make its node: copies that showed one outside the form's data then bind to it.
    if let Some(data) = &mut bound_data {
        for (path, ..) in nodes.iter().filter(|(path, ..)| pdfcraft_xfa::is_global_node(tpl, path)) {
            if data.get(path).is_none() {
                data.apply(&pdfcraft_xfa::DataOp::Value { path: path.clone(), text: String::new() });
            }
        }
    }
    let won: HashSet<pdfcraft_cos::ObjRef> = winners.iter().map(|f| f.obj).collect();
    let node_paths: HashSet<&pdfcraft_xfa::DataPath> = nodes.iter().map(|(path, ..)| path).collect();
    let winner_soms: Vec<String> = winners.iter().map(|f| field_som(doc, f.obj, &f.name)).collect();
    let names: HashSet<&str> = winner_soms.iter().map(|som| pdfcraft_xfa::som_name(som)).collect();
    // The cheapest comparison first: only fields of a winner's name are looked up in the data, and
    // only those on its node in the template.
    let peers_with_nodes: Vec<(pdfcraft_xfa::FieldDatum, Node)> = data
        .iter()
        .filter_map(|f| {
            if won.contains(&f.obj) || matches!(f.data, pdfcraft_xfa::FieldData::None) {
                return None;
            }
            let som = field_som(doc, f.obj, &f.name);
            if !names.contains(pdfcraft_xfa::som_name(&som)) {
                return None;
            }
            let path = pdfcraft_xfa::bound_path(tpl, bound_data.as_ref(), &som);
            if path.is_empty() || !node_paths.contains(&path) {
                return None;
            }
            let bind = pdfcraft_xfa::shared_bind_at(tpl, &som, &path)?;
            let node = (path, bind, passwords.contains(&f.obj));
            nodes.contains(&node).then(|| (f.clone(), node))
        })
        .collect();
    if peers_with_nodes.is_empty() {
        return Ok(SharedWrite::default());
    }
    let peers: Vec<pdfcraft_xfa::FieldDatum> = peers_with_nodes.iter().map(|(f, _)| f.clone()).collect();
    let report = pdfcraft_xfa::write_datasets_with(doc, Some(tpl), &winners, *datasets).map_err(|e| e.to_string())?;
    if report.stream.is_some() {
        *datasets = report.stream;
    }
    // A node the writer skipped keeps its value, and its copies take that from the data as it
    // is; the nodes written still reach their copies, or the write of every field's value that
    // follows would let a stale copy put the old value back.
    let form_fields = pdfcraft_forms::fields(doc);
    let form_by_obj: HashMap<pdfcraft_cos::ObjRef, &pdfcraft_forms::Field> = form_fields.iter().map(|f| (f.obj, f)).collect();
    let is_single_choice = |f: &pdfcraft_forms::Field| {
        f.kind == pdfcraft_forms::FieldKind::Combo || (f.kind == pdfcraft_forms::FieldKind::List && !f.has(pdfcraft_forms::flags::MULTI_SELECT))
    };
    let mut empty_choice: HashMap<&Node, bool> = HashMap::new();
    for (node, obj) in &winner_nodes {
        if let Some(wf) = form_by_obj.get(obj)
            && is_single_choice(wf)
        {
            if wf.value.len() == 1 && wf.value[0].is_empty() {
                empty_choice.insert(node, true);
            } else if wf.value.is_empty() {
                empty_choice.insert(node, false);
            }
        }
    }
    let update_of: HashMap<pdfcraft_cos::ObjRef, FieldValue> = xfa_updates_for_objects(doc, Some(tpl), &peers).into_iter().collect();
    let changes: Vec<pdfcraft_forms::FieldChange> = peers_with_nodes
        .iter()
        .filter_map(|(peer, node)| {
            let copy = form_by_obj.get(&peer.obj)?;
            if let Some(&selected_empty) = empty_choice.get(node)
                && is_single_choice(copy)
            {
                let want = if selected_empty { vec![String::new()] } else { Vec::new() };
                return (copy.value != want).then(|| bound_change(copy, &FieldValue::Choice(want))).flatten();
            }
            bound_change(copy, update_of.get(&peer.obj)?)
        })
        .collect();
    // As a script's change: a read-only copy takes the value too (a user edit would be refused).
    // Apply independently so one copy refusing its value does not discard the edit or block other
    // copies from updating.
    let results = pdfcraft_forms::apply_script_changes_each(doc, &changes, &mut pdfcraft_forms::NoScripts).map_err(|e| e.to_string())?;
    let mut warnings = report.warnings;
    let mut skipped = HashSet::new();
    for (c, res) in changes.into_iter().zip(results) {
        match res {
            Ok(()) => {}
            Err(pdfcraft_forms::FormError::Cos(e)) => return Err(e.to_string()),
            Err(e) => {
                warnings.push(format!("shared copy could not take the new value: {e}"));
                if let Some(obj) = c.object {
                    skipped.insert(obj);
                }
            }
        }
    }
    Ok(SharedWrite { warnings, skipped })
}
