use super::dates::{data_date_pattern, data_to_iso, iso_to_data, iso_to_pattern, pattern_to_iso};
use super::path::{data_path, parse_datasets, som_to_path};
use super::times::{canonical_to_pattern, pattern_to_canonical, shows_data_time};
use super::{DataPath, Dict, Document, ObjRef, Object, Template};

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

/// The on and off item values of a check box (`/PCItems`), or the widget's on state.
fn items_of(doc: &Document, f: &FieldDatum) -> (String, String) {
    let d = doc.get(f.obj);
    let items: Vec<String> = d
        .as_dict()
        .and_then(|d| d.get(b"PCItems").map(|o| doc.resolve(o)))
        .and_then(|a| a.as_array().map(|a| a.iter().filter_map(|x| x.as_string().map(|s| s.to_text())).collect()))
        .unwrap_or_default();
    let on = items.first().cloned().unwrap_or_else(|| "1".into());
    let off = items.get(1).cloned().unwrap_or_default();
    (on, off)
}

/// Grouped fixed decimals on static forms. Keep the digits as text so even
/// large values round-trip without a floating-point conversion.
struct DecimalPicture {
    currency: bool,
    digits: usize,
    places: usize,
}

impl DecimalPicture {
    fn of(doc: &Document, tpl: Option<&Template>, f: &FieldDatum, som: &str) -> Option<Self> {
        let obj = doc.get(f.obj);
        let d = obj.as_dict()?;
        if d.get(crate::pdf::SOM_KEY).is_some()
            || d.get(b"AA").is_some_and(|a| doc.resolve(a).as_dict().is_some_and(|aa| aa.get(b"K").is_some() || aa.get(b"F").is_some()))
        {
            return None;
        }
        let field = super::template_field(tpl?, som)?;
        if !field.numeric || field.data_picture.is_some() {
            return None;
        }
        let picture = field.display_picture.as_deref()?;
        let body = picture.strip_prefix("num(en_US){").or_else(|| picture.strip_prefix("num{"))?.strip_suffix('}')?;
        let (whole, fraction) = body.strip_prefix('$').unwrap_or(body).split_once('.')?;
        let mut groups = whole.strip_suffix(",zz9")?.split(',');
        let first = groups.next()?;
        if !(1..=3).contains(&first.len()) || !first.bytes().all(|c| c == b'z') || !groups.all(|g| g == "zzz") {
            return None;
        }
        if !(1..=18).contains(&fraction.len()) || !fraction.bytes().all(|c| c == b'9') {
            return None;
        }
        Some(Self { currency: body.starts_with('$'), digits: whole.len() - whole.matches(',').count(), places: fraction.len() })
    }

    fn show(&self, raw: &str) -> Option<String> {
        let (sign, number) = raw.strip_prefix('-').map_or(("", raw), |s| ("-", s));
        let (whole, fraction) = number.split_once('.').unwrap_or((number, ""));
        if whole.is_empty()
            || whole.len() > self.digits
            || fraction.len() > self.places
            || number.ends_with('.')
            || !whole.bytes().chain(fraction.bytes()).all(|c| c.is_ascii_digit())
        {
            return None;
        }
        let mut shown = String::from(sign);
        if self.currency {
            shown.push('$');
        }
        for (i, digit) in whole.chars().enumerate() {
            if i > 0 && (whole.len() - i).is_multiple_of(3) {
                shown.push(',');
            }
            shown.push(digit);
        }
        shown.push('.');
        shown.push_str(fraction);
        shown.extend(std::iter::repeat_n('0', self.places - fraction.len()));
        Some(shown)
    }

    fn stored(&self, typed: &str) -> String {
        let raw = typed.replace([',', '$'], "");
        if self.show(&raw).as_deref() == Some(typed) { raw } else { typed.to_owned() }
    }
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

/// [`data_path`] when the template is known, else [`som_to_path`].
pub(super) fn path_of(tpl: Option<&Template>, som: &str) -> DataPath {
    match tpl {
        Some(t) => data_path(t, som),
        None => som_to_path(som),
    }
}

/// The values the datasets should hold for `fields`, by data path: dates in each field's data
/// picture (or ISO), check and radio states, choice values as saved.
pub(super) fn wanted(doc: &Document, fields: &[FieldDatum], tpl: Option<&Template>) -> Vec<Want> {
    let mut out = Vec::new();
    // The datasets as they are, read once and only for a time or grouped decimal field.
    let data = std::cell::OnceCell::new();
    let data = || data.get_or_init(|| crate::read_packets(doc).ok().flatten().and_then(|p| parse_datasets(&p.xdp)));
    for f in fields {
        let som = som_of(doc, f);
        let path = path_of(tpl, &som);
        if path.is_empty() {
            continue;
        }
        let text = match &f.data {
            // A time goes into the data canonically (`HH:MM:SS`); text that isn't one, as typed. A
            // field still showing the time its data holds keeps that data as it is.
            FieldData::Text(t) if let Some(ps) = time_patterns_of(doc, f) => match data().as_ref().and_then(|d| d.value_at(&path)) {
                Some(old) if shows_data_time(&old, t, &ps[0]) => old,
                _ => ps.iter().find_map(|p| pattern_to_canonical(t, p)).unwrap_or_else(|| t.clone()),
            },
            FieldData::Text(t) if let Some(pic) = DecimalPicture::of(doc, tpl, f, &som) => match data().as_ref().and_then(|d| d.value_at(&path)) {
                Some(old) if old == *t || pic.show(&old).as_ref() == Some(t) => old,
                _ => pic.stored(t),
            },
            FieldData::Text(t) => match date_pattern_of(doc, f) {
                Some(p) => match pattern_to_iso(t, &p) {
                    // The date goes into the data in the field's data picture, or as an ISO date.
                    Some(iso) => iso_to_data(iso, data_date_pattern(tpl, &som).as_deref()),
                    None => t.clone(),
                },
                None => t.clone(),
            },
            FieldData::Check(on) => {
                let (on_item, off_item) = items_of(doc, f);
                if *on { on_item } else { off_item }
            }
            FieldData::Radio(sel) => radio_dataset_value(doc, f, sel),
            FieldData::None => continue,
        };
        out.push(Want { som, path, text, ensure: false });
    }
    out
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
    let Ok(Some(p)) = crate::read_packets(doc) else { return Vec::new() };
    let Some(data) = parse_datasets(&p.xdp) else { return Vec::new() };
    let mut out = Vec::new();
    for (index, f) in fields.iter().enumerate() {
        let som = som_of(doc, f);
        let path = path_of(tpl, &som);
        let Some(text) = data.value_at(&path) else { continue };
        let text = text.as_str();
        let value = match &f.data {
            FieldData::Text(_) if let Some(ps) = time_patterns_of(doc, f) => FieldData::Text(canonical_to_pattern(text, &ps[0])),
            FieldData::Text(_) if let Some(pic) = DecimalPicture::of(doc, tpl, f, &som) => {
                FieldData::Text(pic.show(text).unwrap_or_else(|| text.to_owned()))
            }
            FieldData::Text(_) => FieldData::Text(match date_pattern_of(doc, f) {
                Some(pat) => iso_to_pattern(&data_to_iso(text, data_date_pattern(tpl, &som).as_deref()), &pat),
                None => text.to_string(),
            }),
            FieldData::Check(_) => {
                let (on, _) = items_of(doc, f);
                FieldData::Check(is_on(text, &on))
            }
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
    if t == on {
        return true;
    }
    !matches!(t.to_ascii_lowercase().as_str(), "" | "0" | "off" | "false" | "no") && on.trim().is_empty()
}
