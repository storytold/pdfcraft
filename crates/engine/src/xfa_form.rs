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

/// Apply comb settings from a static XFA template to existing text fields. The live form tree
/// includes hidden and unplaced fields, which have no page item to look up.
pub(crate) fn xfa_apply_static_comb_fields(
    doc: &pdfcraft_cos::Document,
    warnings: &mut Vec<String>,
) -> Result<Option<(pdfcraft_cos::Document, Vec<String>)>, String> {
    // A static form is complete without its template: packets or a template that cannot be read
    // leave the fields as the file has them, as they do for every other reader of them on opening
    // (the data's values, the form's scripts), rather than add a warning to a form that opens.
    let Ok(Some(packets)) = pdfcraft_xfa::read_packets(doc) else { return Ok(None) };
    // A `<comb>` element is all the template is read for here, and the word alone is not one: the
    // OPM SF-86 has no comb field but asks about "combat" and "combined" service, and reading its
    // 14 MB template for that found nothing to apply and a template past the XML reader's limits.
    if packets.needs_rendering || !packets.has_fields || !pdfcraft_xfa::may_have_element(&packets.xdp, "comb") {
        return Ok(None);
    }
    // Converting existing widgets would modify the field flags and appearances covered by a signature.
    if pdfcraft_sign::has_signatures(doc) {
        return Ok(None);
    }
    let Ok(tpl) = pdfcraft_xfa::template_of(doc) else { return Ok(None) };
    let data = pdfcraft_xfa::data_of(doc);
    let uses = pdfcraft_xfa::page_area_uses(doc, &tpl);
    let live = pdfcraft_xfa::form_events_paged(&tpl, data.as_ref(), &pdfcraft_xfa::overrides(doc), &uses);
    if live.truncated {
        return Err("the static XFA form tree exceeded its limit while reading comb fields".into());
    }
    let mut combs = std::collections::HashMap::new();
    collect_static_comb_fields(&live.root, &mut combs);
    if combs.is_empty() {
        return Ok(None);
    }
    // On a copy, adopted whole: a failure part-way leaves the caller's fields as they were.
    let mut working = doc.clone();
    let changed = write_static_comb_fields(&mut working, &combs, warnings)?;
    Ok((!changed.is_empty()).then_some((working, changed)))
}

#[derive(Clone, Copy)]
struct StaticComb {
    cells: usize,
    border: Option<pdfcraft_xfa::model::CombBorder>,
    default_limit: bool,
}

/// Give each text field whose template field is in `combs` (by SOM path: its cells and divider
/// style) the Comb flag, that `/MaxLen` and a redrawn appearance. Returns the fields changed.
fn write_static_comb_fields(
    doc: &mut pdfcraft_cos::Document,
    combs: &std::collections::HashMap<String, StaticComb>,
    warnings: &mut Vec<String>,
) -> Result<Vec<String>, String> {
    let mut changed = Vec::new();
    let mut changed_widgets = std::collections::HashSet::new();
    for field in pdfcraft_forms::fields(doc) {
        if field.kind != pdfcraft_forms::FieldKind::Text || field.has(pdfcraft_forms::flags::PASSWORD | pdfcraft_forms::flags::FILE_SELECT) {
            continue;
        }
        let som = pdfcraft_xfa::data::field_som(doc, field.obj, &field.name);
        let Some(&StaticComb { cells, border, default_limit }) = combs.get(&som) else { continue };
        if default_limit && warnings.len() < MAX_XFA_WARNINGS {
            note_warnings(warnings, &[format!("{}: the comb has no cell count or character limit; it accepts one character", field.name)]);
        }
        let max_len = cells.min(100_000);
        if max_len == 0 {
            continue;
        }
        let flags = (field.flags | pdfcraft_forms::flags::COMB) & !(pdfcraft_forms::flags::MULTILINE | pdfcraft_forms::flags::RICH_TEXT);
        let settings_changed = flags != field.flags || field.max_len != Some(max_len);
        let mut field_changed = settings_changed;
        if settings_changed {
            doc.update_dict(field.obj, |d| {
                d.set(b"Ff".to_vec(), pdfcraft_cos::Object::Int(i64::from(flags)));
                d.set(b"MaxLen".to_vec(), pdfcraft_cos::Object::Int(max_len as i64));
            })
            .map_err(|e| e.to_string())?;
        }
        for widget in &field.widgets {
            // A foreign producer can draw the comb correctly with no private border key.
            // Keep its authored appearance intact when its flags and cell count already agree.
            let object = doc.get(widget.obj);
            let Some(d) = object.as_dict() else { continue };
            let normal = d.get(b"AP").and_then(|ap| doc.resolve(ap).as_dict().and_then(|ap| ap.get(b"N").map(|n| doc.resolve(n))));
            let drawn = matches!(normal.as_deref(), Some(pdfcraft_cos::Object::Stream(_)));
            if !settings_changed && drawn && !d.contains(pdfcraft_xfa::COMB_BORDER_KEY) {
                continue;
            }
            let border_matches = comb_border_matches(doc, widget.obj, border);
            if !settings_changed && drawn && border_matches {
                continue;
            }
            if !border_matches {
                doc.update_dict(widget.obj, |d| match border {
                    Some(edge) => {
                        let mut comb = pdfcraft_cos::Dict::new();
                        comb.set(b"C".to_vec(), pdfcraft_cos::Object::Array(edge.color.0.iter().map(|v| pdfcraft_cos::Object::Real(*v)).collect()));
                        comb.set(b"W".to_vec(), pdfcraft_cos::Object::Real(edge.thickness));
                        d.set(pdfcraft_xfa::COMB_BORDER_KEY.to_vec(), pdfcraft_cos::Object::Dict(comb));
                    }
                    None => {
                        d.remove(pdfcraft_xfa::COMB_BORDER_KEY);
                    }
                })
                .map_err(|e| e.to_string())?;
            }
            changed_widgets.insert(widget.obj);
            field_changed = true;
        }
        if field_changed {
            changed.push(field.name);
        }
    }
    if !changed_widgets.is_empty() {
        pdfcraft_forms::redraw_selected_widgets(doc, &changed_widgets).map_err(|e| e.to_string())?;
    }
    Ok(changed)
}

fn collect_static_comb_fields(node: &pdfcraft_xfa::FormNode, combs: &mut std::collections::HashMap<String, StaticComb>) {
    if node.kind == Some(pdfcraft_xfa::NodeKind::Field)
        && let Some(cells) = node.comb_cells
    {
        combs.insert(node.som.clone(), StaticComb { cells, border: node.comb_border, default_limit: node.default_comb_limit });
    }
    for child in &node.children {
        collect_static_comb_fields(child, combs);
    }
}

fn comb_border_matches(doc: &pdfcraft_cos::Document, widget: pdfcraft_cos::ObjRef, expected: Option<pdfcraft_xfa::model::CombBorder>) -> bool {
    let object = doc.get(widget);
    let Some(dict) = object.as_dict() else { return false };
    let Some(expected) = expected else { return !dict.contains(pdfcraft_xfa::COMB_BORDER_KEY) };
    let Some(comb) = dict.get(pdfcraft_xfa::COMB_BORDER_KEY).map(|v| doc.resolve(v)) else { return false };
    let Some(comb) = comb.as_dict() else { return false };
    let Some(color) = comb.get(b"C").map(|v| doc.resolve(v)) else { return false };
    let Some(color) = color.as_array() else { return false };
    if color.len() != 3 {
        return false;
    }
    let correct_color = color
        .iter()
        .zip(expected.color.0)
        .all(|(actual, wanted)| doc.resolve(actual).as_f64().is_some_and(|actual| (actual - wanted).abs() < 0.000_001));
    let correct_width =
        comb.get(b"W").map(|v| doc.resolve(v)).and_then(|v| v.as_f64()).is_some_and(|actual| (actual - expected.thickness).abs() < 0.000_001);
    correct_color && correct_width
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

/// After the XFA data changed outside the fields (an import, a picture): a laid-out form is
/// laid out again from the data (then, when `calculate`, its calculations run), and the
/// fields take the data's values.
pub(crate) fn xfa_after_data_change(doc: &mut pdfcraft_cos::Document, cx: &mut EditCtx, calculate: bool) -> Result<(), EditError> {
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
        let r = guard(|| xfa::on_data_replaced(doc, &tpl, calculate, &mut run))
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
    let taken = xfa_values_from_datasets(doc).map_err(EditError::Write)?;
    if !taken.is_empty() {
        cx.xfa_out.console.push(format!("{} field value(s) taken from the imported data", taken.len()));
    }
    // Not laid out again (a static form, or scripts off): fields the data no longer holds are
    // emptied, so the data replaced is the data shown.
    if cx.xfa.is_none() && calculate {
        let data = xfa_field_data(doc);
        let present: std::collections::HashSet<String> = pdfcraft_xfa::read_values(doc, &data).into_iter().map(|(n, _)| n).collect();
        for f in pdfcraft_forms::fields(doc) {
            if present.contains(&f.name) || f.value.is_empty() {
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
            if let Err(e) = pdfcraft_forms::set_value(doc, &f.name, &empty) {
                cx.xfa_out.errors.push(format!("{}: not emptied by the import: {e}", f.name));
            }
        }
    }
    Ok(())
}

/// Give the fields the values the XFA datasets hold (a form filled in another viewer). Returns
/// the names of the fields that changed.
pub(crate) fn xfa_values_from_datasets(doc: &mut pdfcraft_cos::Document) -> Result<Vec<String>, String> {
    let data = xfa_field_data(doc);
    let updates = xfa_updates_from_datasets(doc, None, &data);
    // All at once: one by one, each value would read the whole form again, which took minutes
    // on a form with thousands of fields.
    let Ok(results) = pdfcraft_forms::set_values(doc, &updates) else { return Ok(Vec::new()) };
    Ok(updates.into_iter().zip(results).filter(|(_, r)| r.is_ok()).map(|((name, _), _)| name).collect())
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

/// The SOM path of a field object: its `/PCSom` when PdfCraft generated it, else `name`.
fn field_som(doc: &pdfcraft_cos::Document, obj: pdfcraft_cos::ObjRef, name: &str) -> String {
    doc.get(obj)
        .as_dict()
        .and_then(|d| d.get(pdfcraft_xfa::SOM_KEY).map(|o| doc.resolve(o)))
        .and_then(|o| o.as_string().map(|s| s.to_text()))
        .unwrap_or_else(|| name.to_string())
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
    let fields = pdfcraft_forms::fields(doc);
    let written_objs = written_objects(&fields, written);
    let mut path_counts: HashMap<pdfcraft_xfa::DataPath, usize> = HashMap::new();
    let entries: Vec<(&pdfcraft_forms::Field, String, pdfcraft_xfa::DataPath)> = fields
        .iter()
        .filter(|f| !matches!(f.kind, pdfcraft_forms::FieldKind::PushButton | pdfcraft_forms::FieldKind::Signature))
        .filter_map(|f| {
            let som = field_som(doc, f.obj, &f.name);
            let path = pdfcraft_xfa::data_path(tpl, &som);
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
            let key = (path, pdfcraft_xfa::shared_bind(tpl, &som)?);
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
/// master page lays out) the value the edit gave one of them. `changed`: the fields the edit gave
/// values, in order, each by name and by object when the edit named one. XFA 3.3 p. 87: a change
/// to one bound field goes to the data node, and from there to every other field bound to it. So
/// the value the edit gave goes into that node, and each other copy takes it from there, through
/// its own picture, items or states. Copies are the fields with the same data path whose binds
/// carry the same data reference ([`pdfcraft_xfa::shared_bind`]); references are not resolved.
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
    /// A data node a field shares: its data path and the data reference of its bind.
    type Node = (pdfcraft_xfa::DataPath, Option<String>);
    if changed.is_empty() || !pdfcraft_xfa::has_shared_bindings(tpl) {
        return Ok(SharedWrite::default());
    }
    let data = xfa_field_data(doc);
    // The data node a field shares with others, if it does (buttons and signatures hold no value).
    let shared_node = |f: &pdfcraft_xfa::FieldDatum| -> Option<Node> {
        if matches!(f.data, pdfcraft_xfa::FieldData::None) {
            return None;
        }
        let som = field_som(doc, f.obj, &f.name);
        let bind = pdfcraft_xfa::shared_bind(tpl, &som)?;
        let path = pdfcraft_xfa::data_path(tpl, &som);
        (!path.is_empty()).then_some((path, bind))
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
    for (name, obj) in changed.iter().rev() {
        let found = match obj {
            Some(obj) => by_obj.get(obj).copied().filter(|f| f.name == *name),
            None => by_name.get(name.as_str()).copied(),
        };
        let Some(f) = found else { continue };
        let Some(node) = shared_node(f) else { continue };
        if nodes.insert(node.clone()) {
            winner_nodes.push((node, f.obj));
            winners.push(f.clone());
        }
    }
    if winners.is_empty() {
        return Ok(SharedWrite::default());
    }
    let won: HashSet<pdfcraft_cos::ObjRef> = winners.iter().map(|f| f.obj).collect();
    let node_paths: HashSet<&pdfcraft_xfa::DataPath> = nodes.iter().map(|(path, _)| path).collect();
    // Compare the cheaper data_path first so the template is only searched for the bind of fields
    // that match.
    let peers_with_nodes: Vec<(pdfcraft_xfa::FieldDatum, Node)> = data
        .iter()
        .filter_map(|f| {
            if won.contains(&f.obj) || matches!(f.data, pdfcraft_xfa::FieldData::None) {
                return None;
            }
            let som = field_som(doc, f.obj, &f.name);
            let path = pdfcraft_xfa::data_path(tpl, &som);
            if path.is_empty() || !node_paths.contains(&path) {
                return None;
            }
            let node = (path, pdfcraft_xfa::shared_bind(tpl, &som)?);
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
    // Each copy's own check-box on state.
    let on_states: HashMap<pdfcraft_cos::ObjRef, String> =
        form_fields.iter().filter_map(|f| Some((f.obj, f.widgets.iter().find_map(|w| w.on_state.clone())?))).collect();
    let update_of: HashMap<pdfcraft_cos::ObjRef, FieldValue> = xfa_updates_for_objects(doc, Some(tpl), &peers).into_iter().collect();
    let changes: Vec<pdfcraft_forms::FieldChange> = peers_with_nodes
        .iter()
        .filter_map(|(peer, node)| {
            if let Some(&selected_empty) = empty_choice.get(node)
                && let Some(pf) = form_by_obj.get(&peer.obj)
                && is_single_choice(pf)
            {
                let want = if selected_empty { vec![String::new()] } else { Vec::new() };
                return (pf.value != want).then(|| pdfcraft_forms::FieldChange {
                    name: peer.name.clone(),
                    object: Some(peer.obj),
                    value: Some(want),
                    bound: true,
                    ..Default::default()
                });
            }
            let value = match update_of.get(&peer.obj)? {
                FieldValue::Text(t) => vec![t.clone()],
                FieldValue::Choice(v) => v.clone(),
                FieldValue::Radio(v) => v.clone().into_iter().collect(),
                FieldValue::Check(true) => vec![on_states.get(&peer.obj).cloned().unwrap_or_else(|| "1".into())],
                FieldValue::Check(false) => Vec::new(),
                // The datasets give only the values above.
                FieldValue::Widget(_) | FieldValue::ChoiceIndices(_) => return None,
            };
            Some(pdfcraft_forms::FieldChange {
                name: peer.name.clone(),
                object: Some(peer.obj),
                value: Some(value),
                bound: true,
                ..Default::default()
            })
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
