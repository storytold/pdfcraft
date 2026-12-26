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

/// The form's fields as the XFA data layer wants them.
fn xfa_field_data(doc: &pdfcraft_cos::Document) -> Vec<pdfcraft_xfa::FieldDatum> {
    field_data(pdfcraft_forms::fields(doc))
}

/// `fields` as the XFA data layer wants them.
fn field_data(fields: Vec<pdfcraft_forms::Field>) -> Vec<pdfcraft_xfa::FieldDatum> {
    use pdfcraft_forms::FieldKind as K;
    fields
        .into_iter()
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
    let data = xfa_field_data(doc);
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

/// What a form's XFA data holds that taking the XFA out loses. It compares the data with the
/// fields, so it takes the form as it was before either went.
pub(crate) struct XfaDataLosses {
    /// Values no field holds ([`pdfcraft_xfa::unheld_values`]); `None` when that can't be told.
    unheld: Option<usize>,
    /// Fields whose value differs from the data's (data PdfCraft could not read into them).
    differ: usize,
}

impl XfaDataLosses {
    pub(crate) fn of(doc: &pdfcraft_cos::Document) -> Self {
        Self::with(doc, &xfa_field_data(doc))
    }

    /// The losses when the fields of `before` were flattened, which left `after` and drew the
    /// widgets `drawn` ([`pdfcraft_edit::Flattened::widgets`]): a field that went without being drawn (it was on no page or of no size, or
    /// its appearance drew nothing) holds its value no more, and neither does one drawn without it.
    pub(crate) fn of_flattened(
        before: &pdfcraft_cos::Document,
        after: &pdfcraft_cos::Document,
        drawn: &std::collections::HashMap<pdfcraft_cos::ObjRef, bool>,
    ) -> Self {
        let stay: std::collections::HashSet<pdfcraft_cos::ObjRef> = pdfcraft_forms::fields(after).into_iter().map(|f| f.obj).collect();
        let shown = |f: &pdfcraft_forms::Field| {
            use pdfcraft_forms::FieldKind as K;
            f.widgets.iter().any(|w| match f.value.first() {
                // Empty or off, its place on the page looks as it did, drawn or not; an image
                // field's picture is on the page itself. That takes a place.
                None => w.page.is_some() && w.rect[2] - w.rect[0] > 1e-9 && w.rect[3] - w.rect[1] > 1e-9,
                Some(on) => drawn.get(&w.obj).is_some_and(|by_state| match f.kind {
                    // Of its widgets, one drawn on, or one that looks the same on and off.
                    K::CheckBox => !by_state || w.state.as_deref() != Some("Off"),
                    // The button that is on. Others of the group can share the name of its on
                    // state, so it is their own state that tells.
                    K::Radio => w.state.as_ref().or(w.on_state.as_ref()).is_none_or(|s| s == on),
                    // Drawn as asterisks.
                    K::Text => !f.has(pdfcraft_forms::flags::PASSWORD),
                    _ => true,
                }),
            })
        };
        let kept = pdfcraft_forms::fields(before).into_iter().filter(|f| stay.contains(&f.obj) || shown(f)).collect();
        Self::with(before, &field_data(kept))
    }

    /// The losses when the fields of `data` hold their values.
    fn with(doc: &pdfcraft_cos::Document, data: &[pdfcraft_xfa::FieldDatum]) -> Self {
        Self { unheld: pdfcraft_xfa::unheld_values(doc, data), differ: differing_fields(doc, data) }
    }

    /// The losses, as lines for the user (empty when there are none).
    fn notes(&self) -> Vec<String> {
        let mut out = Vec::new();
        match self.unheld {
            Some(0) => {}
            Some(n) => out.push(format!("{n} value(s) the form's XFA data held that no field showed are gone with it")),
            None => out.push("The form's XFA data could not be compared with its fields, so data the fields didn't show may be gone with it".into()),
        }
        if self.differ > 0 {
            out.push(format!(
                "{} field(s) held a value other than the form's XFA data (data PdfCraft could not read into them); the data's version is gone",
                self.differ
            ));
        }
        out
    }
}

/// The values a choice field's XFA data `text` picks: saved values, one per line for a multi-select
/// list; shown text stands for its saved value (an older viewer may have written it).
fn picked_values(f: &pdfcraft_forms::Field, text: &str) -> Vec<String> {
    let saved = |v: &str| f.options.iter().find(|(e, s)| e == v || s == v).map_or(v.to_string(), |(e, _)| e.clone());
    if f.has(pdfcraft_forms::flags::MULTI_SELECT) {
        text.lines().map(str::trim).filter(|l| !l.is_empty()).map(saved).collect()
    } else {
        vec![saved(text.trim())]
    }
}

/// How many fields hold a value other than the one the form's data has for them.
fn differing_fields(doc: &pdfcraft_cos::Document, data: &[pdfcraft_xfa::FieldDatum]) -> usize {
    use pdfcraft_forms::FieldKind as K;
    let fields = pdfcraft_forms::fields(doc);
    // Check boxes whose data is neither of their items: it reads as not checked, which the box may
    // well be, but the text itself is only in the data. Read as text, the data comes as it is.
    let boxes: Vec<_> = data.iter().filter(|d| matches!(d.data, pdfcraft_xfa::FieldData::Check(_))).collect();
    let as_text: Vec<_> = boxes
        .iter()
        .map(|d| pdfcraft_xfa::FieldDatum { obj: d.obj, name: d.name.clone(), data: pdfcraft_xfa::FieldData::Text(String::new()) })
        .collect();
    let unread: std::collections::HashSet<String> = pdfcraft_xfa::read_values(doc, &as_text)
        .into_iter()
        .filter(|(name, text)| {
            let pdfcraft_xfa::FieldData::Text(text) = text else { return false };
            boxes.iter().find(|d| d.name == *name).is_some_and(|d| !pdfcraft_xfa::is_check_item(doc, d, text))
        })
        .map(|(name, _)| name)
        .collect();
    pdfcraft_xfa::read_values(doc, data)
        .into_iter()
        .filter(|(name, value)| {
            let Some(f) = fields.iter().find(|f| f.name == *name) else { return false };
            match value {
                pdfcraft_xfa::FieldData::Text(t) if t.trim().is_empty() => false,
                pdfcraft_xfa::FieldData::Text(t) if matches!(f.kind, K::Combo | K::List) => f.value != picked_values(f, t),
                pdfcraft_xfa::FieldData::Text(t) => f.value.join("\n") != *t,
                pdfcraft_xfa::FieldData::Check(on) => f.value.is_empty() == *on || unread.contains(name),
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
        .count()
}

/// Take the XFA out of `doc` and note what went with it: the packets, the data the fields don't
/// hold (`lost`), and what no longer works (buttons that did nothing but run scripts).
pub(crate) fn strip_xfa(doc: &mut pdfcraft_cos::Document, cx: &mut EditCtx, lost: &XfaDataLosses) -> Result<(), EditError> {
    let r = pdfcraft_xfa::strip(doc).map_err(|e| EditError::Write(e.to_string()))?;
    cx.xfa_removed.extend(r.notes());
    cx.xfa_removed.extend(lost.notes());
    cx.xfa_lost.extend(lost.notes());
    cx.xfa_lost.extend(r.losses());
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
    let fields = pdfcraft_forms::fields(doc);
    // The first field of each name, as a lookup by name would find it.
    let mut by_name = std::collections::HashMap::new();
    for f in &fields {
        by_name.entry(f.name.as_str()).or_insert(f);
    }
    let mut updates = Vec::new();
    for (name, value) in pdfcraft_xfa::read_values(doc, &data) {
        let Some(f) = by_name.get(name.as_str()) else { continue };
        let new = match value {
            pdfcraft_xfa::FieldData::Text(t) if matches!(f.kind, pdfcraft_forms::FieldKind::Combo | pdfcraft_forms::FieldKind::List) => {
                let picked = picked_values(f, &t);
                (f.value != picked).then_some(FieldValue::Choice(picked))
            }
            pdfcraft_xfa::FieldData::Text(t) => (f.value.join("\n") != t).then_some(FieldValue::Text(t)),
            pdfcraft_xfa::FieldData::Check(on) => (f.value.is_empty() == on).then_some(FieldValue::Check(on)),
            // The data holds the item; the field takes the on state of the button saving writes it
            // for ([`radio_button`]), which with `/Opt` may be a position (`1` is the state `/0`).
            pdfcraft_xfa::FieldData::Radio(sel) => {
                let datum = data.iter().find(|d| d.name == name);
                let state = sel.map(|v| radio_button(doc, f, datum, &v));
                (f.value.first() != state.as_ref()).then_some(FieldValue::Radio(state))
            }
            pdfcraft_xfa::FieldData::None => None,
        };
        if let Some(v) = new {
            updates.push((name, v));
        }
    }
    // All at once: one by one, each value would read the whole form again, which took minutes
    // on a form with thousands of fields.
    let Ok(results) = pdfcraft_forms::set_values(doc, &updates) else { return Ok(Vec::new()) };
    Ok(updates.into_iter().zip(results).filter(|(_, r)| r.is_ok()).map(|((name, _), _)| name).collect())
}
