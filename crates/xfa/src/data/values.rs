use super::dates::{data_date_pattern, data_to_iso, iso_to_data, iso_to_pattern, pattern_to_iso};
use super::path::{
    bound_path, choice_at, data_path, earlier_nodes, earlier_value, is_choice, is_global_node, own_node, som_to_path, was_written_elsewhere,
};
use super::times::{canonical_to_pattern, pattern_to_canonical, shows_data_time};
use super::{DataNode, DataPath, Dict, Document, ObjRef, Object, Template};

/// What a field holds, for writing the datasets.
#[derive(Clone, Debug, PartialEq)]
pub enum FieldData {
    Text(String),
    /// Checked or not.
    Check(bool),
    /// The selected button, if any: written from its on-state name (the data gets its item, see
    /// `radio_dataset_value`), read as the data's item, which is its export value.
    Radio(Option<String>),
    /// Nothing to write (buttons, signatures).
    None,
}

/// One field of the AcroForm, as the engine sees it.
#[derive(Clone, Debug, PartialEq)]
pub struct FieldDatum {
    /// The terminal field dictionary (where `/PCSom` and `/PCItems` live).
    pub obj: ObjRef,
    /// The fully qualified field name (a static form's SOM path).
    pub name: String,
    pub data: FieldData,
}

pub(super) fn text_of(doc: &Document, d: &Dict, key: &[u8]) -> Option<String> {
    d.get(key).map(|o| doc.resolve(o)).and_then(|o| o.as_string().map(|s| s.to_text()))
}

/// The SOM path of a field: its `/PCSom` when PdfCraft generated it, else its name.
fn som_of(doc: &Document, f: &FieldDatum) -> String {
    doc.get(f.obj).as_dict().and_then(|d| text_of(doc, d, crate::pdf::SOM_KEY)).unwrap_or_else(|| f.name.clone())
}

/// Each button of a radio group, in `/Kids` order: its (`/PCOn` item, on-state name, `/Opt`
/// entry). A group without `/Kids` is its own one widget.
fn radio_widgets(doc: &Document, f: &FieldDatum) -> Vec<(Option<String>, Option<String>, Option<String>)> {
    let Some(group) = doc.get(f.obj).as_dict().cloned() else { return Vec::new() };
    let kids = group.get(b"Kids").map(|k| doc.resolve(k)).and_then(|k| k.as_array().cloned()).unwrap_or_else(|| vec![Object::Ref(f.obj)]);
    // One export value per widget, as the field's `/Opt` lists them (an entry may be an
    // `[export display]` pair, as a choice field's are).
    let exports: Option<Vec<Option<String>>> = group
        .get(b"Opt")
        .map(|o| doc.resolve(o))
        .and_then(|o| o.as_array().cloned())
        .map(|opt| {
            opt.iter()
                .map(|o| match &*doc.resolve(o) {
                    Object::Array(pair) => pair.first().and_then(|e| doc.resolve(e).as_string().map(|s| s.to_text())),
                    other => other.as_string().map(|s| s.to_text()),
                })
                .collect()
        })
        .filter(|opt: &Vec<Option<String>>| opt.len() == kids.len());
    kids.iter()
        .enumerate()
        .filter_map(|(i, kid)| {
            let widget = doc.resolve(kid).as_dict().cloned()?;
            let original = text_of(doc, &widget, b"PCOn");
            let state = widget
                .get(b"AP")
                .map(|ap| doc.resolve(ap))
                .and_then(|ap| ap.as_dict().and_then(|a| a.get(b"N").cloned()))
                .and_then(|n| doc.resolve(&n).as_dict().cloned())
                .and_then(|n| n.iter().map(|(k, _)| name_text(k)).find(|k| k != "Off"));
            let export = exports.as_ref().and_then(|e| e.get(i).cloned().flatten());
            Some((original, state, export))
        })
        .collect()
}

/// An on-state name's bytes in the spelling a radio group's AcroForm value has, so the two can
/// be compared: UTF-8 names read as themselves, other bytes (Shift-JIS states) and `#` are
/// written `#XX`, as in PDF name syntax. This is `pdfcraft_forms::name_text`, which this crate
/// can't depend on; the value saving gets is read through it, and the state opening returns is
/// written back through its inverse, `pdfcraft_forms::name_bytes`.
/// The engine checks that the two spell names alike (`xfa_and_forms_spell_names_alike`).
pub fn name_text(bytes: &[u8]) -> String {
    let escape = |b: u8| format!("#{b:02X}");
    match std::str::from_utf8(bytes) {
        Ok(s) => s.replace('#', "#23"),
        Err(_) => bytes.iter().map(|&b| if (0x21..=0x7e).contains(&b) && b != b'#' { char::from(b).to_string() } else { escape(b) }).collect(),
    }
}

/// The datasets text for a radio group. The AcroForm value is an appearance-state name
/// (`New York` is stored as `New_York`); `/PCOn` on the selected widget is the original item.
/// Without it, a group with one `/Opt` entry per widget exports that entry: its state names may
/// be positions (`/0`, `/1`; ISO 32000-2 Table 230), and the data holds the item (`1`, `2`).
/// `sel` is the selected on-state name; with none selected the text is empty.
/// [`radio_state_for_item`] reads it back.
pub fn radio_dataset_value(doc: &Document, f: &FieldDatum, sel: &Option<String>) -> String {
    let Some(selected) = sel.as_deref().filter(|s| !s.is_empty() && *s != "Off") else {
        return String::new();
    };
    let widgets = radio_widgets(doc, f);
    // `sel` is an on-state name, so every widget's state is compared before any `/PCOn`: with
    // states `/0` `/1` and items `1` `2`, the state `1` is the second widget, not the first
    // one's item.
    let by_state = widgets.iter().find(|(_, state, _)| state.as_deref() == Some(selected));
    let by_item = || widgets.iter().find(|(original, _, _)| original.as_deref() == Some(selected));
    match by_state.or_else(by_item) {
        Some((original, _, export)) => original.clone().or_else(|| export.clone()).unwrap_or_else(|| selected.to_string()),
        None => selected.to_string(),
    }
}

/// The on-state name of the radio button whose item is `item` in the datasets, as
/// [`radio_dataset_value`] writes it: the first button whose `/PCOn`, else its `/Opt` entry,
/// else its on-state name, equals `item`. So a saved selection reopens on the same button even
/// when one button's `/PCOn` equals another's `/Opt` entry. `None` when no button writes `item`
/// (data from elsewhere); the caller then reads it as an export value or state name.
pub fn radio_state_for_item(doc: &Document, f: &FieldDatum, item: &str) -> Option<String> {
    radio_widgets(doc, f).into_iter().find_map(|(original, state, export)| {
        let state = state?;
        let written = original.or(export).unwrap_or_else(|| state.clone());
        (written == item).then_some(state)
    })
}

/// The on and off item values of a check box.
struct BoxItems {
    on: String,
    off: String,
    /// A static form's box: PdfCraft writes `1` for it when it is on.
    one: bool,
}

/// The items of a check box: its `/PCItems`, or in a static form its own widget's `/Opt` entry
/// or on state, as a radio button's ([`radio_dataset_value`]).
fn items_of(doc: &Document, f: &FieldDatum) -> BoxItems {
    let d = doc.get(f.obj);
    let items: Vec<String> = d
        .as_dict()
        .and_then(|d| d.get(b"PCItems").map(|o| doc.resolve(o)))
        .and_then(|a| a.as_array().map(|a| a.iter().filter_map(|x| x.as_string().map(|s| s.to_text())).collect()))
        .unwrap_or_default();
    let own = || radio_widgets(doc, f).into_iter().find_map(|(_, state, export)| export.or(state));
    let one = items.is_empty();
    let on = items.first().cloned().or_else(own).unwrap_or_else(|| "1".into());
    let off = items.get(1).cloned().unwrap_or_default();
    BoxItems { on, off, one }
}

/// Whether `text`, the value of the node at `path`, turns on the box at `som` with these `items`.
fn turns_on(tpl: Option<&Template>, som: &str, path: &DataPath, items: &BoxItems, text: &str) -> bool {
    // `1` can't tell which box of a choice is on, except in the place of its own.
    let one = || tpl.is_none_or(|t| choice_at(t, path).is_none_or(|on| !on.contains("1") && data_path(t, som) == *path));
    is_on(text, &items.on) || (items.one && text.trim() == "1" && one())
}

/// The Acrobat date pattern a field's value is kept in: what its keystroke action names
/// (`AFDate_KeystrokeEx("yyyy-mm-dd")`, the edit picture's), else its format action (a field laid
/// out before the format action took the display picture names the same pattern in both).
fn date_pattern_of(doc: &Document, f: &FieldDatum) -> Option<String> {
    let d = doc.get(f.obj);
    let aa = doc.resolve(d.as_dict()?.get(b"AA")?);
    let aa = aa.as_dict()?;
    let named = |key: &[u8], call: &str| -> Option<String> {
        let action = doc.resolve(aa.get(key)?);
        let js = text_of(doc, action.as_dict()?, b"JS")?;
        let rest = js.get(js.find(call)? + call.len()..)?;
        let body = rest.get(rest.find('"')? + 1..)?;
        Some(body.get(..body.find('"')?)?.to_string())
    };
    named(b"K", "AFDate_KeystrokeEx(").or_else(|| named(b"F", "AFDate_FormatEx("))
}

/// The time patterns of a time field PdfCraft laid out (#8411): its `AFTime_KeystrokeEx`, which
/// it holds the time in, then its `AFTime_FormatEx`, which a time may also be typed in.
fn time_patterns_of(doc: &Document, f: &FieldDatum) -> Option<Vec<String>> {
    let d = doc.get(f.obj);
    let d = d.as_dict()?;
    // Only the fields PdfCraft generated: another form's time script says nothing of its data.
    d.get(crate::DATE_KEY)?;
    let aa = doc.resolve(d.get(b"AA")?);
    let aa = aa.as_dict()?;
    let named = |key: &[u8], call: &str| -> Option<String> {
        let action = doc.resolve(aa.get(key)?);
        let js = text_of(doc, action.as_dict()?, b"JS")?;
        let rest = js.get(js.find(call)? + call.len()..)?;
        let body = rest.get(rest.find('"')? + 1..)?;
        Some(body.get(..body.find('"')?)?.to_string())
    };
    let patterns: Vec<String> = [named(b"K", "AFTime_KeystrokeEx("), named(b"F", "AFTime_FormatEx(")].into_iter().flatten().collect();
    (!patterns.is_empty()).then_some(patterns)
}

/// A value to write: where (the field's SOM path, and the data path it binds to) and what.
pub(super) struct Want {
    pub(super) som: String,
    pub(super) path: DataPath,
    pub(super) text: String,
    /// Create the node even for an empty value (an instance of a repeating subform).
    pub(super) ensure: bool,
}

/// `tpl`, or the document's own template when none is given (parsed once).
pub(super) fn with_template<T>(doc: &Document, tpl: Option<&Template>, f: impl FnOnce(Option<&Template>) -> T) -> T {
    match tpl {
        Some(t) => f(Some(t)),
        None => {
            let parsed = crate::script::template_of(doc).ok();
            f(parsed.as_ref())
        }
    }
}

/// [`bound_path`] when the template is known, else [`som_to_path`].
pub(super) fn path_of(tpl: Option<&Template>, data: Option<&DataNode>, som: &str) -> DataPath {
    match tpl {
        Some(t) => bound_path(t, data, som),
        None => som_to_path(som),
    }
}

/// What the data holds for the value of `f` alone, at `som`: a date in its data picture, a box or
/// radio button's item. `held`: what it holds now. `None` for a field without a value.
fn own_text(doc: &Document, tpl: Option<&Template>, f: &FieldDatum, som: &str, held: impl Fn() -> Option<String>) -> Option<String> {
    Some(match &f.data {
        // A time goes into the data canonically (`HH:MM:SS`); text that isn't one, as typed. A
        // field still showing the time its data holds keeps that data as it is.
        FieldData::Text(t) if let Some(ps) = time_patterns_of(doc, f) => match held() {
            Some(old) if shows_data_time(&old, t, &ps[0]) => old,
            _ => ps.iter().find_map(|p| pattern_to_canonical(t, p)).unwrap_or_else(|| t.clone()),
        },
        FieldData::Text(t) => match date_pattern_of(doc, f) {
            Some(p) => match pattern_to_iso(t, &p) {
                // The date goes into the data in the field's data picture, or as an ISO date.
                Some(iso) => iso_to_data(iso, data_date_pattern(tpl, som).as_deref()),
                None => t.clone(),
            },
            None => t.clone(),
        },
        FieldData::Check(on) => {
            let items = items_of(doc, f);
            match (on, items.one) {
                (true, true) => "1".into(),
                (true, false) => items.on,
                (false, _) => items.off,
            }
        }
        FieldData::Radio(sel) => radio_dataset_value(doc, f, sel),
        FieldData::None => return None,
    })
}

/// The values the datasets should hold for `fields`, by data path: dates in each field's data
/// picture (or ISO), check and radio states, choice values as saved.
pub(super) fn wanted(doc: &Document, fields: &[FieldDatum], tpl: Option<&Template>) -> Vec<Want> {
    let mut out = Vec::new();
    // The datasets as they are, read once and only for a time field or a form whose template says
    // that a field may be bound elsewhere than its own path.
    let data = std::cell::OnceCell::new();
    let data = || data.get_or_init(|| super::datasets_of(doc));
    let elsewhere = tpl.is_some_and(|t| !t.global_names.is_empty() || !t.bound_names.is_empty());
    // The global values one of `fields` has an answer for.
    let mut answered = std::collections::HashSet::new();
    for f in fields {
        let som = som_of(doc, f);
        let path = path_of(tpl, if elsewhere { data().as_ref() } else { None }, &som);
        if path.is_empty() {
            continue;
        }
        let is_shared = tpl.is_some_and(|t| is_global_node(t, &path));
        let text = match &f.data {
            FieldData::Check(on) => {
                let items = items_of(doc, f);
                let choice = tpl.is_some_and(|t| is_choice(t, &path));
                let held = || data().as_ref().filter(|_| is_shared)?.value_at(&path).filter(|t| !t.trim().is_empty());
                match held() {
                    _ if *on && items.one && !choice => "1".into(),
                    _ if *on => items.on,
                    // The value is another object's, such as another box that is on: this one being
                    // off says nothing.
                    Some(held) if !turns_on(tpl, &som, &path, &items, &held) => continue,
                    _ => items.off,
                }
            }
            _ => match own_text(doc, tpl, f, &som, || data().as_ref().and_then(|d| d.value_at(&path))) {
                Some(text) => text,
                None => continue,
            },
        };
        let off_box = f.data == FieldData::Check(false);
        if !off_box && is_shared && !text.trim().is_empty() {
            answered.insert(path.clone());
        }
        // A field emptied now would show what an earlier version saved again.
        if text.trim().is_empty()
            && let Some(earlier) = tpl.filter(|_| elsewhere).and_then(|t| earlier_value(t, data().as_ref()?, &som))
        {
            out.push((off_box, Want { som: som.clone(), path: earlier, text: String::new(), ensure: false }));
        }
        out.push((off_box, Want { som, path, text, ensure: false }));
    }
    // An empty field or a box that is off doesn't say the value another field has.
    let is_answer = |off_box: bool, w: &Want| !off_box && !w.text.trim().is_empty();
    out.into_iter().filter(|(off_box, w)| is_answer(*off_box, w) || !answered.contains(&w.path)).map(|(_, w)| w).collect()
}

/// The `fields` an earlier version was the last to save, and the writes that empty the nodes it wrote
/// them in ([`earlier_nodes`]): their own nodes lack what they hold in the file. Those nodes tell,
/// or an own node without a value; so does a `1` for a box that is on, where `1` is now the item
/// of another one that is off. Copies of one global value that differ in the file are written each
/// to its own node instead, so no copy's answer replaces another's. A field whose own node can't
/// take a value is left as it is.
pub(super) fn saved_elsewhere(doc: &Document, tpl: &Template, fields: &[FieldDatum]) -> (Vec<FieldDatum>, Vec<super::DataOp>) {
    let (mut saved, mut ops, mut for_one) = (std::collections::BTreeMap::new(), Vec::new(), std::collections::HashMap::new());
    let Some(data) = super::datasets_of(doc) else { return (Vec::new(), ops) };
    for f in fields {
        let som = som_of(doc, f);
        let path = own_node(tpl, Some(&data), &som);
        if data.get(&path).is_some_and(|node| !node.can_hold_value()) {
            continue;
        }
        let held = data.value_at(&path).filter(|v| !v.trim().is_empty());
        if !was_written_elsewhere(&som) {
            let one = held.is_some_and(|v| v.trim() == "1") && choice_at(tpl, &path).is_some_and(|items| items.contains("1"));
            if one && f.data == FieldData::Check(true) {
                let items = items_of(doc, f);
                let wrote_one = items.one && items.on.trim() != "1" && data_path(tpl, &som) == path;
                for_one.entry(path).or_insert_with(Vec::new).push((wrote_one, f));
            }
            continue;
        }
        // What that version wrote for the field; for a box that is off now, when it was on.
        let on = FieldDatum { data: if f.data == FieldData::Check(false) { FieldData::Check(true) } else { f.data.clone() }, ..f.clone() };
        let Some(wrote) = own_text(doc, Some(tpl), &on, &som, || held.clone()).filter(|text| !text.is_empty()) else { continue };
        let nodes = earlier_nodes(tpl, &data, &som, |text| text == wrote);
        if held.is_none() || !nodes.is_empty() {
            let text = own_text(doc, Some(tpl), f, &som, || held.clone()).unwrap_or_default();
            saved.entry(path).or_insert_with(Vec::new).push((data_path(tpl, &som), text, f.clone()));
        }
        ops.extend(nodes.into_iter().map(|path| super::DataOp::Value { path, text: String::new() }));
    }
    // The boxes of a choice are one answer, though only one of them is on.
    let differ = |(path, copies): &(DataPath, Vec<(DataPath, String, FieldDatum)>)| {
        !is_choice(tpl, path) && copies.windows(2).any(|pair| pair[0].1 != pair[1].1)
    };
    let (apart, shared): (Vec<_>, Vec<_>) = saved.into_iter().partition(differ);
    ops.extend(apart.into_iter().flat_map(|(_, copies)| copies).map(|(path, text, _)| super::DataOp::Value { path, text }));
    let mut saved: Vec<FieldDatum> = shared.into_iter().flat_map(|(_, copies)| copies).map(|(_, _, f)| f).collect();
    saved.extend(for_one.into_values().filter(|boxes| boxes.iter().all(|(wrote_one, _)| *wrote_one)).flatten().map(|(_, f)| f.clone()));
    (saved, ops)
}

/// The values the datasets hold for `fields`: `(field name, what it should hold)`, only for
/// fields the data mentions.
pub fn read_values(doc: &Document, fields: &[FieldDatum]) -> Vec<(String, FieldData)> {
    read_values_with(doc, None, fields)
}

/// [`read_values`] with the form's parsed template when the caller has it; `None` parses the
/// document's.
pub fn read_values_with(doc: &Document, tpl: Option<&Template>, fields: &[FieldDatum]) -> Vec<(String, FieldData)> {
    with_template(doc, tpl, |t| values_at(doc, t, fields)).into_iter().map(|(i, v)| (fields[i].name.clone(), v)).collect()
}

/// [`read_values_with`] naming each field by its object, for forms where several fields share a
/// name.
pub fn read_field_values_with(doc: &Document, tpl: Option<&Template>, fields: &[FieldDatum]) -> Vec<(ObjRef, FieldData)> {
    with_template(doc, tpl, |t| values_at(doc, t, fields)).into_iter().map(|(i, v)| (fields[i].obj, v)).collect()
}

/// The values the document's datasets hold for `fields`, read in each field's data picture and
/// shown in its own pattern; only fields the data mentions. Each is given with the index of its
/// field in `fields`.
fn values_at(doc: &Document, tpl: Option<&Template>, fields: &[FieldDatum]) -> Vec<(usize, FieldData)> {
    let Some(data) = super::datasets_of(doc) else { return Vec::new() };
    let mut out = Vec::new();
    for (index, f) in fields.iter().enumerate() {
        let som = som_of(doc, f);
        let path = path_of(tpl, Some(&data), &som);
        let Some(text) = data.value_at(&path) else { continue };
        let text = text.as_str();
        let value = match &f.data {
            FieldData::Text(_) if let Some(ps) = time_patterns_of(doc, f) => FieldData::Text(canonical_to_pattern(text, &ps[0])),
            FieldData::Text(_) => FieldData::Text(match date_pattern_of(doc, f) {
                Some(pat) => iso_to_pattern(&data_to_iso(text, data_date_pattern(tpl, &som).as_deref()), &pat),
                None => text.to_string(),
            }),
            FieldData::Check(_) => FieldData::Check(turns_on(tpl, &som, &path, &items_of(doc, f), text)),
            FieldData::Radio(_) => FieldData::Radio((!text.trim().is_empty()).then(|| text.trim().to_string())),
            FieldData::None => continue,
        };
        out.push((index, value));
    }
    out
}

/// Does a data value mean "checked" for a button whose on value is `on`?
pub fn is_on(text: &str, on: &str) -> bool {
    let t = text.trim();
    if t == on || (!t.is_empty() && t == on.trim()) {
        return true;
    }
    !matches!(t.to_ascii_lowercase().as_str(), "" | "0" | "off" | "false" | "no") && on.trim().is_empty()
}
