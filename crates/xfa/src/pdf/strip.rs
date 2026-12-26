use super::{
    AREA_KEY, CLICK_KEY, DATE_KEY, Dict, Document, GROUPS, IMAGE_FIELD_KEY, LAYOUT_KEY, NODE_KEY, ObjRef, Object, PdfString, RELEVANT_KEY, SOM_KEY,
    XfaError, js_action,
};

/// What laying a form out says when it took the usage rights off (see [`drop_usage_rights`]).
pub(crate) const USAGE_RIGHTS_REMOVED: &str =
    "the form's usage rights were removed: laying it out voids them, and a form with void usage rights can open with every field locked";

/// The screen-only and print-only groups an earlier layout of the form made ([`RELEVANT_KEY`]),
/// found among the document's optional content groups.
pub(super) fn earlier_groups(doc: &Document, catalog: &Dict) -> [Option<ObjRef>; 2] {
    let mut out = [None; 2];
    let ocgs = catalog
        .get(b"OCProperties")
        .map(|p| doc.resolve(p))
        .and_then(|p| p.as_dict().and_then(|p| p.get(b"OCGs").map(|o| doc.resolve(o))))
        .and_then(|o| o.as_array().cloned())
        .unwrap_or_default();
    for r in ocgs.iter().filter_map(Object::as_ref).take(MAX_GROUPS_SEARCHED) {
        let key = doc.get(r).as_dict().and_then(|d| d.name(RELEVANT_KEY).map(<[u8]>::to_vec));
        if let Some(g) = key.and_then(|k| GROUPS.iter().position(|(name, ..)| name.as_bytes() == k.as_slice()))
            && let Some(slot) = out.get_mut(g)
            && slot.is_none()
        {
            *slot = Some(r);
        }
    }
    out
}

/// Most optional content groups looked at for an earlier layout's.
const MAX_GROUPS_SEARCHED: usize = 10_000;

/// What [`strip`] took out, for the user to be told (the packets held more than the fields).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stripped {
    /// The packets removed, by name (`template`, `datasets`, `config`, `signature`, …).
    pub packets: Vec<String>,
    /// Buttons whose click ran an XFA script, and image fields: they do nothing from now on.
    pub script_buttons: usize,
    pub image_fields: usize,
    /// What the layout left out (pictures, rows past the cap), now for good.
    pub layout_warnings: Vec<String>,
    /// Reader usage rights (`/Perms /UR3`) were removed: changing the form voids them anyway.
    pub usage_rights: bool,
    /// Private keys removed from field dictionaries (`/PCSom`, `/PCXfaClick`, …).
    pub field_keys: usize,
    /// Date fields now holding and typed in the pattern they show ([`static_date`]).
    pub date_fields: usize,
    /// Time fields now holding and typed in the pattern they show ([`static_date`]).
    pub time_fields: usize,
}

impl Stripped {
    /// What was dropped, as lines for the user (empty when nothing worth saying).
    pub fn notes(&self) -> Vec<String> {
        let mut out = Vec::new();
        if !self.packets.is_empty() {
            out.push(format!("The XFA was taken out of the form: its {} packet(s) are gone from the saved file", self.packets.join(", ")));
        }
        out.extend(self.losses());
        out
    }

    /// [`Self::notes`] without the line about the packets: what the form lost that it doesn't
    /// show (working buttons, layout, rights) or now holds differently, which a user looking at
    /// the result would not notice. The data no field held is told apart: see
    /// [`crate::unheld_values`], to be asked before the fields or the XFA go.
    pub fn losses(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.script_buttons + self.image_fields > 0 {
            out.push(format!("{} button(s) that ran XFA scripts and {} image field(s) do nothing now", self.script_buttons, self.image_fields));
        }
        for w in &self.layout_warnings {
            out.push(format!("Kept as laid out: {w}"));
        }
        if self.usage_rights {
            out.push("Adobe Reader extended features were removed (changing the form voids them)".into());
        }
        if self.date_fields > 0 {
            out.push(format!(
                "{} date field(s) now hold and take their dates as they show them: a static form can't keep a date one way and show it another",
                self.date_fields
            ));
        }
        if self.time_fields > 0 {
            out.push(format!(
                "{} time field(s) now hold and take their times as they show them: a static form can't keep a time one way and show it another",
                self.time_fields
            ));
        }
        out
    }
}

/// What a document's XFA entry says, from its dictionaries alone (no packet decoded).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct XfaShape {
    /// `/NeedsRendering true`: the form expects to be laid out from the template. Its configuration
    /// may ask for that too, which [`Self::opened_as`] adds.
    pub needs_rendering: bool,
    /// The AcroForm has fields of its own.
    pub has_fields: bool,
    /// PdfCraft laid the form out: the layout mark is there.
    pub laid_out: bool,
    /// A page of the document shows that layout: [`Self::laid_out`], and what it wrote is there.
    pub layout_shown: bool,
}

impl XfaShape {
    /// The shape of a form that opened as a dynamic one or not. A form with fields can ask to be
    /// laid out in its configuration packet, which takes decoding to read, so [`xfa_shape`] doesn't
    /// tell; opening does.
    pub fn opened_as(mut self, dynamic: bool) -> Self {
        self.needs_rendering |= dynamic && self.has_fields;
        self
    }

    /// Whether taking the XFA out leaves the pages every viewer shows: those PdfCraft laid out, or
    /// a static form's own. A dynamic form that was never laid out has only placeholder pages:
    /// stripping it would leave nothing. The mark alone says that a form was laid out, as it does
    /// on opening: a layout without fields from before each page carried its key shows it nowhere
    /// else.
    pub fn strippable(self) -> bool {
        self.laid_out || (!self.needs_rendering && self.has_fields)
    }

    /// Whether the form can be made a static one: it has fields to keep, on pages of its own or
    /// on those a page of the document shows PdfCraft laid out.
    pub fn convertible(self) -> bool {
        self.has_fields && !self.unlaid()
    }

    /// Whether the form is still to be laid out: it asks for that, and no page shows it was done.
    /// Without fields the mark is taken at its word, as in [`Self::strippable`].
    pub fn unlaid(self) -> bool {
        self.needs_rendering && !self.layout_shown && (self.has_fields || !self.laid_out)
    }
}

/// The document's XFA entry, if any, without decoding a packet.
pub fn xfa_shape(doc: &Document) -> Option<XfaShape> {
    let root = doc.root()?;
    let catalog = doc.get(root);
    let catalog = catalog.as_dict()?;
    let acro = doc.resolve(catalog.get(b"AcroForm")?);
    let acro = acro.as_dict()?;
    acro.get(b"XFA")?;
    let bool_of = |v: Option<&Object>| matches!(v.map(|v| doc.resolve(v)).as_deref(), Some(Object::Bool(true)));
    let needs_rendering = bool_of(catalog.get(b"NeedsRendering")) || bool_of(acro.get(b"NeedsRendering"));
    let has_fields = acro.get(b"Fields").map(|f| doc.resolve(f)).and_then(|f| f.as_array().map(|a| !a.is_empty())).unwrap_or(false);
    let laid_out = acro.get(LAYOUT_KEY).is_some_and(|m| marked_pages(&doc.resolve(m)).is_some());
    // The mark alone doesn't show it: another program may have put the placeholder pages back, or
    // kept the mark when it made the file anew.
    let layout_shown = laid_out && shows_layout(doc, catalog);
    Some(XfaShape { needs_rendering, has_fields, laid_out, layout_shown })
}

/// How many pages a layout mark says were laid out, when it is one [`super::write_form`] leaves: a
/// dictionary that counts at least one page. A mark of any other kind (`null`, a number, an empty
/// dictionary) is no layout.
fn marked_pages(mark: &Object) -> Option<usize> {
    mark.as_dict()?.int(b"Pages").filter(|n| *n >= 1).map(|n| n.min(100_000) as usize)
}

/// Most page tree nodes and annotations looked at for what a layout wrote.
const MAX_LAYOUT_SEARCHED: usize = 20_000;

/// Whether a page of the document is one laying the form out wrote: it names its page area
/// ([`AREA_KEY`]), or, in a file laid out before pages did, holds a widget with a SOM path (its
/// own, or its radio group's). A document too large to look through says neither, so there the mark
/// is believed.
fn shows_layout(doc: &Document, catalog: &Dict) -> bool {
    let mut left = MAX_LAYOUT_SEARCHED;
    let mut seen = std::collections::HashSet::new();
    let mut todo: Vec<ObjRef> = catalog.get(b"Pages").and_then(Object::as_ref).into_iter().collect();
    let has_som = |d: &Dict| d.contains(SOM_KEY) || d.get(b"Parent").is_some_and(|p| doc.resolve(p).as_dict().is_some_and(|p| p.contains(SOM_KEY)));
    while let Some(r) = todo.pop() {
        if left == 0 {
            return true;
        }
        left -= 1;
        if !seen.insert(r) {
            continue;
        }
        let node = doc.get(r);
        let Some(node) = node.as_dict() else { continue };
        if node.contains(AREA_KEY) {
            return true;
        }
        let list = |key: &[u8]| {
            node.get(key)
                .map(|v| doc.resolve(v))
                .and_then(|v| v.as_array().map(|a| a.iter().filter_map(Object::as_ref).take(MAX_LAYOUT_SEARCHED).collect::<Vec<_>>()))
        };
        for a in list(b"Annots").unwrap_or_default() {
            if left == 0 {
                return true;
            }
            left -= 1;
            if doc.get(a).as_dict().is_some_and(has_som) {
                return true;
            }
        }
        // The first page first: a form is laid out from there.
        todo.extend(list(b"Kids").unwrap_or_default().into_iter().rev());
    }
    false
}

/// A field's values to write: the key (`/V` or `/DV`) and its new text.
type NewValues = Vec<(&'static [u8], String)>;

/// A date or time field PdfCraft laid out, made one a static form keeps working in other viewers. The
/// layout keeps its value as an ISO date (or as typed), types it in its edit pattern (`/AA /K`)
/// and shows it in its display pattern (`/AA /F`). A static form can do neither: another viewer
/// checks typing against the keystroke pattern but reads the value again in the format's, so
/// only dates that read both ways pass, and those show misread. So its keystroke takes the
/// format's pattern, and its value and default value, when they read as dates in the edit
/// pattern or as ISO dates, are written in it. A time field's the same, its value read in the
/// edit pattern or canonically (`HH:MM:SS`). The new `/AA` and values, or `None` when nothing
/// changes, and whether it is a time field.
fn static_date(doc: &Document, d: &Dict) -> Option<(Dict, NewValues, bool)> {
    let aa = doc.resolve(d.get(b"AA")?).as_dict()?.clone();
    let pattern = |key: &[u8], call: &str| {
        let action = doc.resolve(aa.get(key)?).as_dict()?.clone();
        let js = doc.resolve(action.get(b"JS")?).as_string()?.to_text();
        let rest = js.trim().strip_prefix(call)?.trim_start().strip_prefix("(\"")?;
        rest.split_once("\")").map(|(p, _)| p.to_string())
    };
    // A legacy edit-picture value can have two distinct readings (e.g. "111" in HM).
    // Preserve both values and actions rather than guessing which time the user intended.
    // A time field (#8411): the same, its value read in the typed pattern or canonically.
    if let (Some(shown), Some(typed)) = (pattern(b"F", "AFTime_FormatEx"), pattern(b"K", "AFTime_KeystrokeEx")) {
        if [b"V".as_slice(), b"DV"]
            .iter()
            .filter_map(|key| d.get(key).and_then(|v| doc.resolve(v).as_string().map(|s| s.to_text())))
            .any(|text| crate::data::time_pattern_is_ambiguous(&text, &typed))
        {
            return None;
        }
        let mut aa = aa;
        if typed != shown {
            aa.set(b"K".to_vec(), js_action(&format!("AFTime_KeystrokeEx(\"{shown}\");")));
        }
        let mut values = Vec::new();
        for key in [b"V".as_slice(), b"DV"] {
            let Some(text) = d.get(key).and_then(|v| doc.resolve(v).as_string().map(|s| s.to_text())) else { continue };
            let canonical = crate::data::pattern_to_canonical(&text, &typed).unwrap_or_else(|| text.clone());
            let written = crate::data::canonical_to_pattern(&canonical, &shown);
            if written != text {
                values.push((key, written));
            }
        }
        return (typed != shown || !values.is_empty()).then_some((aa, values, true));
    }
    let shown = pattern(b"F", "AFDate_FormatEx")?;
    let typed = pattern(b"K", "AFDate_KeystrokeEx")?;
    let mut aa = aa;
    if typed != shown {
        aa.set(b"K".to_vec(), js_action(&format!("AFDate_KeystrokeEx(\"{shown}\");")));
    }
    let mut values = Vec::new();
    for key in [b"V".as_slice(), b"DV"] {
        let Some(text) = d.get(key).and_then(|v| doc.resolve(v).as_string().map(|s| s.to_text())) else { continue };
        let iso = [typed.as_str(), "yyyy-mm-dd", "yyyymmdd"].iter().find_map(|p| crate::data::pattern_to_iso(&text, p));
        if let Some(iso) = iso.map(|iso| crate::data::iso_to_pattern(&iso, &shown)).filter(|v| *v != text) {
            values.push((key, iso));
        }
    }
    (typed != shown || !values.is_empty()).then_some((aa, values, false))
}

/// Most field dictionaries walked for their private keys.
const MAX_STRIP_FIELDS: usize = 1_000_000;

/// Take the XFA out of a document, leaving what every viewer shows: the pages as laid out
/// and, when the fields were kept, an ordinary AcroForm. The packets (template, data and
/// all), `/NeedsRendering`, the layout mark, the overrides and Reader usage rights go, and
/// the fields lose the private keys PdfCraft gave them. A flattened form (no fields left)
/// becomes a plain PDF; one with its fields becomes a static form that Adobe's viewers no
/// longer lay out again. The report says what stopped working, so the user can be told (data no
/// field held is asked for before: [`crate::unheld_values`]); the caller decides whether the form
/// is one to strip ([`XfaShape::strippable`], [`XfaShape::convertible`]). A document without XFA is left as it is.
pub fn strip(doc: &mut Document) -> Result<Stripped, XfaError> {
    let mut out = Stripped::default();
    let Some(root) = doc.root() else { return Ok(out) };
    let Some(mut catalog) = doc.get(root).as_dict().cloned() else { return Ok(out) };
    let acro_obj = catalog.get(b"AcroForm").cloned();
    let Some(acro_obj) = acro_obj else { return Ok(out) };
    let Some(mut acro) = doc.resolve(&acro_obj).as_dict().cloned() else { return Ok(out) };
    let Some(xfa) = acro.get(b"XFA").cloned() else { return Ok(out) };
    // What is about to go, while it can still be read.
    out.layout_warnings = existing_layout(doc).map(|r| r.warnings).unwrap_or_default();
    let mut streams: Vec<ObjRef> = Vec::new();
    match &*doc.resolve(&xfa) {
        Object::Array(items) => {
            let mut i = 0;
            while i < items.len() {
                let name = items.get(i).and_then(|n| n.as_string()).map(|s| s.to_text());
                let stream = if name.is_some() { items.get(i + 1) } else { items.get(i) };
                if let Some(n) = &name {
                    out.packets.push(n.clone());
                }
                if let Some(r) = stream.and_then(Object::as_ref) {
                    streams.push(r);
                }
                i += if name.is_some() { 2 } else { 1 };
            }
        }
        Object::Stream(s) => {
            if let Some(r) = xfa.as_ref() {
                streams.push(r);
            }
            // One XDP: the packets it holds are the envelope's children.
            let text = s.decoded_within(64 << 20).ok().and_then(|b| crate::packets::decode(&b)).map(|(t, _)| t).unwrap_or_default();
            let opts = crate::xml::ParsingOptions { allow_dtd: false, nodes_limit: 1_000_000 };
            if crate::xml_nesting_depth(&text) <= crate::MAX_XML_DEPTH
                && let Ok(parsed) = crate::xml::Document::parse_with_options(&text, opts)
            {
                let root = parsed.root_element();
                if root.tag_name().name() == "xdp" {
                    out.packets.extend(root.children().filter(|c| c.is_element()).map(|c| c.tag_name().name().to_string()).take(32));
                } else {
                    out.packets.push(root.tag_name().name().to_string());
                }
            }
            if out.packets.is_empty() {
                out.packets.push("xdp".into());
            }
        }
        _ => {}
    }
    acro.remove(b"XFA");
    for key in [b"NeedsRendering".as_slice(), LAYOUT_KEY, crate::script::OVERRIDES_KEY] {
        acro.remove(key);
    }
    // The private keys on every field and widget, down the tree (each dictionary once).
    let fields = acro.get(b"Fields").map(|f| doc.resolve(f)).and_then(|f| f.as_array().cloned()).unwrap_or_default();
    let mut seen = std::collections::HashSet::new();
    let mut todo: Vec<ObjRef> = Vec::new();
    let mut kids_seen = std::collections::HashSet::new();
    for r in fields.iter().filter_map(Object::as_ref) {
        if seen.insert(r) && seen.len() <= MAX_STRIP_FIELDS {
            todo.push(r);
        }
    }
    while let Some(r) = todo.pop() {
        let Some(d) = doc.get(r).as_dict().cloned() else { continue };
        if d.contains(CLICK_KEY) {
            out.script_buttons += 1;
        }
        if d.contains(IMAGE_FIELD_KEY) {
            out.image_fields += 1;
        }
        if d.contains(DATE_KEY)
            && let Some((aa, values, time)) = static_date(doc, &d)
        {
            if time {
                out.time_fields += 1;
            } else {
                out.date_fields += 1;
            }
            doc.update_dict(r, |d| {
                d.set(b"AA".to_vec(), Object::Dict(aa));
                for (k, v) in values {
                    d.set(k.to_vec(), Object::String(PdfString::text(&v)));
                }
            })?;
        }
        let private: Vec<Vec<u8>> = [SOM_KEY, CLICK_KEY, IMAGE_FIELD_KEY, DATE_KEY, NODE_KEY, b"PCItems".as_slice()]
            .iter()
            .filter(|k| d.contains(k))
            .map(|k| k.to_vec())
            .collect();
        if !private.is_empty() {
            out.field_keys += private.len();
            doc.update_dict(r, |d| {
                for k in &private {
                    d.remove(k);
                }
            })?;
        }
        // An indirect /Kids array several fields share is read once: its entries are already queued.
        let shared_seen = d.get(b"Kids").and_then(Object::as_ref).is_some_and(|k| !kids_seen.insert(k));
        if !shared_seen && let Some(kids) = d.get(b"Kids").map(|k| doc.resolve(k)).and_then(|k| k.as_array().cloned()) {
            for k in kids.iter().filter_map(Object::as_ref) {
                if seen.insert(k) && seen.len() <= MAX_STRIP_FIELDS {
                    todo.push(k);
                }
            }
        }
    }
    match acro_obj.as_ref() {
        Some(r) => doc.set(r, Object::Dict(acro)),
        None => catalog.set(b"AcroForm".to_vec(), Object::Dict(acro)),
    }
    catalog.remove(b"NeedsRendering");
    // The screen-only and print-only layers stay, as the pages use them; only their key goes.
    for r in earlier_groups(doc, &catalog).into_iter().flatten() {
        doc.update_dict(r, |d| {
            d.remove(RELEVANT_KEY);
        })?;
    }
    out.usage_rights = drop_usage_rights(doc, &mut catalog);
    doc.set(root, Object::Dict(catalog));
    // The packet streams are referenced from nowhere else: freed, so an incremental save
    // doesn't carry an unreachable copy of the data.
    for r in streams {
        doc.free(r);
    }
    doc.require_full_save();
    Ok(out)
}

/// Take the usage rights (`/Perms /UR3`, or the older `/UR`) off a catalog, keeping the rest of
/// `/Perms` (a certification's `/DocMDP`). They are signed over the form as it was: once its
/// pages or fields change they are void, and a viewer may lock every field of a form whose
/// usage rights are void, so they go, and the caller says so. Whether there were any.
pub(super) fn drop_usage_rights(doc: &mut Document, catalog: &mut Dict) -> bool {
    let Some(entry) = catalog.get(b"Perms").cloned() else { return false };
    let Some(mut perms) = doc.resolve(&entry).as_dict().cloned() else { return false };
    if !perms.contains(b"UR3") && !perms.contains(b"UR") {
        return false;
    }
    perms.remove(b"UR3");
    perms.remove(b"UR");
    match entry.as_ref() {
        _ if perms.is_empty() => {
            catalog.remove(b"Perms");
        }
        Some(r) => doc.set(r, Object::Dict(perms)),
        None => catalog.set(b"Perms".to_vec(), Object::Dict(perms)),
    }
    true
}

/// The layout a document already carries from an earlier pass, if any.
pub fn existing_layout(doc: &Document) -> Option<crate::Report> {
    let root = doc.root()?;
    let catalog = doc.get(root);
    let acro = doc.resolve(catalog.as_dict()?.get(b"AcroForm")?);
    let mark = doc.resolve(acro.as_dict()?.get(LAYOUT_KEY)?);
    let pages = marked_pages(&mark)?;
    let mark = mark.as_dict()?;
    let warnings = mark
        .get(b"Warnings")
        .map(|w| doc.resolve(w))
        .and_then(|w| w.as_array().cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|w| w.as_string().map(|s| s.to_text()))
        .take(100)
        .collect();
    Some(crate::Report { pages, fields: mark.int(b"Fields").unwrap_or(0).clamp(0, 1_000_000) as usize, template_bytes: 0, warnings })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fields_sharing_a_kids_array_still_lose_their_private_keys_once() {
        let mut doc = Document::new_empty();
        let mut kid = Dict::new();
        kid.set(CLICK_KEY.to_vec(), Object::Int(1));
        let kid = doc.add(Object::Dict(kid));
        let kids = doc.add(Object::Array(vec![Object::Ref(kid)]));
        let parents: Vec<Object> = (0..3)
            .map(|_| {
                let mut p = Dict::new();
                p.set(b"Kids".to_vec(), Object::Ref(kids));
                Object::Ref(doc.add(Object::Dict(p)))
            })
            .collect();
        let mut acro = Dict::new();
        acro.set(b"XFA".to_vec(), Object::Array(Vec::new()));
        acro.set(b"Fields".to_vec(), Object::Array(parents));
        let root = doc.root().unwrap();
        let mut catalog = doc.get(root).as_dict().cloned().unwrap();
        catalog.set(b"AcroForm".to_vec(), Object::Dict(acro));
        doc.set(root, Object::Dict(catalog));
        let out = strip(&mut doc).unwrap();
        assert_eq!(out.script_buttons, 1);
        assert!(!doc.get(kid).as_dict().unwrap().contains(CLICK_KEY));
    }

    #[test]
    fn static_time_conversion_preserves_ambiguous_value_and_actions() {
        let doc = Document::new_empty();
        for (value, default) in [("111", "0111"), ("0111", "111")] {
            let mut aa = Dict::new();
            aa.set(b"F".to_vec(), js_action("AFTime_FormatEx(\"h:MM tt\");"));
            aa.set(b"K".to_vec(), js_action("AFTime_KeystrokeEx(\"HM\");"));
            let mut d = Dict::new();
            d.set(b"AA".to_vec(), Object::Dict(aa));
            d.set(b"V".to_vec(), Object::String(PdfString::text(value)));
            d.set(b"DV".to_vec(), Object::String(PdfString::text(default)));
            assert!(static_date(&doc, &d).is_none(), "ambiguous value or default must preserve the entire field");
        }
    }

    #[test]
    fn static_time_conversion_keeps_adjacent_edit_components_unambiguous() {
        let doc = Document::new_empty();
        let mut aa = Dict::new();
        aa.set(b"F".to_vec(), js_action("AFTime_FormatEx(\"h:MM tt\");"));
        aa.set(b"K".to_vec(), js_action("AFTime_KeystrokeEx(\"HM\");"));
        let mut d = Dict::new();
        d.set(b"AA".to_vec(), Object::Dict(aa));
        let edit_value = crate::data::canonical_to_pattern("01:11:00", "HM");
        assert_eq!(edit_value, "0111");
        d.set(b"V".to_vec(), Object::String(PdfString::text(&edit_value)));
        let (_, values, _) = static_date(&doc, &d).expect("changes");
        assert_eq!(values, vec![(b"V".as_slice(), "1:11 AM".to_string())]);
    }

    /// #8411: a time field typed in one pattern and shown in another is made one a static form
    /// keeps: typed as it shows, its value written that way.
    #[test]
    fn a_time_field_takes_and_holds_its_time_as_it_shows_it() {
        let doc = Document::new_empty();
        let mut aa = Dict::new();
        aa.set(b"F".to_vec(), js_action("AFTime_FormatEx(\"h:MM tt\");"));
        aa.set(b"K".to_vec(), js_action("AFTime_KeystrokeEx(\"HH:MM\");"));
        let mut d = Dict::new();
        d.set(DATE_KEY.to_vec(), Object::Bool(true));
        d.set(b"AA".to_vec(), Object::Dict(aa));
        d.set(b"V".to_vec(), Object::String(PdfString::text("14:30")));
        d.set(b"DV".to_vec(), Object::String(PdfString::text("not yet")));
        let (aa, values, time) = static_date(&doc, &d).expect("changes");
        assert!(time);
        let k = aa.get(b"K").and_then(|k| k.as_dict()).and_then(|k| k.get(b"JS")).and_then(|j| j.as_string()).map(|j| j.to_text());
        assert_eq!(k.as_deref(), Some("AFTime_KeystrokeEx(\"h:MM tt\");"));
        assert_eq!(values, vec![(b"V".as_slice(), "2:30 PM".to_string())], "a time is written as shown; other text stays");
    }
}
