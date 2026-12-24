//! Check box fields that share a name. Fields with one fully qualified name are one field (ISO
//! 32000-2 §12.7.4.2), so ticking one clears the others: filling, reset, scripts, calculation and
//! form data all read and write them joined into one here.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use super::values::{default_value_known, holds, unread_stream};
use super::{Document, Field, FieldKind, FormError, ObjRef, Object, Widget, flags, text_of};

/// The on state of a check box without appearances: the one PdfCraft draws it with.
pub(crate) const DEFAULT_ON: &str = "Yes";

/// A field, or the check box fields sharing a name as one: the first of them, with the widgets and
/// export values of them all, the on state that is on as its value, and read-only when all are.
pub struct JoinedField<'a> {
    field: Cow<'a, Field>,
    /// The other check box fields of the name.
    others: Vec<ObjRef>,
}

impl std::ops::Deref for JoinedField<'_> {
    type Target = Field;

    fn deref(&self) -> &Field {
        &self.field
    }
}

impl JoinedField<'_> {
    /// Whether this is more than one check box field.
    pub(crate) fn is_joined(&self) -> bool {
        !self.others.is_empty()
    }

    /// Whether the document holds this value and shows it: of several check boxes, other widgets than
    /// those the value names can be on, and a box can hold another `/V` than the one that is on.
    pub(crate) fn is_settled(&self, doc: &Document) -> bool {
        let state = self.value.first();
        // Not text (an unread stream) isn't known to be the value either.
        let other = |v: &Object| text_of(v).is_none_or(|v| v != "Off" && !v.is_empty() && Some(&v) != state);
        !self.is_joined()
            || self.widgets.iter().enumerate().all(|(i, w)| self.widget_on(i) == (w.on_state.as_ref() == state))
                && !self.boxes().any(|obj| holds(doc, obj, b"V", other))
    }

    /// [`super::default_value_known`], of every check box of the name.
    pub(crate) fn default_known(&self, doc: &Document) -> bool {
        !self.default.is_empty() || !self.boxes().any(|obj| unread_stream(doc, obj, b"DV"))
    }

    /// The field objects joined here.
    fn boxes(&self) -> impl Iterator<Item = ObjRef> + '_ {
        std::iter::once(self.obj).chain(self.others.iter().copied())
    }

    /// The objects whose `/Ff` can refuse a value: the field when it is read-only; every one of
    /// several check boxes, and each widget of theirs that is read-only.
    pub fn lockable(&self) -> Vec<ObjRef> {
        let widgets = self.widgets.iter().filter(|w| self.is_joined() && w.read_only).map(|w| w.obj);
        self.boxes().filter(|_| self.is_joined() || self.read_only()).chain(widgets).collect()
    }

    /// Whether every widget, of those with the on state `state` when it is given, is read-only.
    pub(crate) fn is_locked(&self, state: Option<&str>) -> bool {
        let mut asked = self.widgets.iter().filter(|w| state.is_none() || w.on_state.as_deref() == state);
        self.read_only() || (!self.widgets.is_empty() && asked.all(|w| w.read_only))
    }

    /// [`Field::export_values`], of several check boxes the one that is on: they can share an on
    /// state and export different values.
    pub fn export_values(&self) -> Vec<String> {
        let on = (0..self.widgets.len()).find(|&i| self.is_joined() && self.widget_on(i)).and_then(|i| self.export_of(i));
        on.map_or_else(|| self.field.export_values(), |export| vec![export.to_owned()])
    }

    /// Give every check box field of the name the `/V` written to this one.
    pub(crate) fn share_value(&self, doc: &mut Document) -> Result<(), FormError> {
        let Some(v) = doc.get(self.obj).as_dict().and_then(|d| d.get(b"V").cloned()) else { return Ok(()) };
        for &other in &self.others {
            doc.update_dict(other, |d| d.set(b"V".to_vec(), v.clone()))?;
        }
        Ok(())
    }
}

/// The longest text of a check box joined with others: a state's name is short, and one long text
/// given to each of many boxes would fill the memory.
const MAX_SHARED_TEXT: usize = 1024;

/// Whether `f` is a check box that is one field with the others of its name.
fn shares_its_name(f: &Field) -> bool {
    let states = f.widgets.iter().filter_map(|w| w.on_state.as_ref().or(w.state.as_ref()));
    f.kind == FieldKind::CheckBox && f.value.iter().chain(&f.default).chain(states).all(|text| text.len() <= MAX_SHARED_TEXT)
}

/// Read the check boxes that share a name as one field: each widget with its on state and whether it
/// is on, then every box with one value, the state that is on, and one default, none when the
/// default of any of them could not be read.
pub(crate) fn share_read_values(doc: &Document, fields: &mut [Field]) {
    let mut named: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, f) in fields.iter().enumerate().filter(|(_, f)| shares_its_name(f)) {
        named.entry(f.name.as_str()).or_default().push(i);
    }
    let groups: Vec<Vec<usize>> = named.into_values().filter(|places| places.len() > 1).collect();
    for places in groups {
        let group = || places.iter().filter_map(|&i| fields.get(i));
        let drawn: HashSet<String> = group().flat_map(|f| &f.widgets).filter_map(|w| w.on_state.clone()).collect();
        for &i in &places {
            if let Some(f) = fields.get_mut(i) {
                settle_states(f, &drawn);
            }
        }
        let group = || places.iter().filter_map(|&i| fields.get(i));
        let value: Vec<String> = group().find_map(state_on).into_iter().collect();
        let known = group().all(|f| default_value_known(doc, f));
        let default: Vec<String> = group().filter(|_| known).find_map(|f| f.default.first().cloned()).into_iter().collect();
        for &i in &places {
            if let Some(f) = fields.get_mut(i) {
                f.value.clone_from(&value);
                f.default.clone_from(&default);
            }
        }
    }
}

/// Give each widget of check box `f` the on state and the state it goes without. One without
/// appearances has the on state its `/AS` names, else its field's own entries, unless another box
/// of the name has that one (`drawn`): each box can hold the value of them all.
fn settle_states(f: &mut Field, drawn: &HashSet<String>) {
    let named = |s: &&String| *s != "Off" && !s.is_empty();
    let own = f.value.first().into_iter().chain(f.default.first()).filter(named).find(|s| !drawn.contains(*s));
    let own = |w: &Widget| w.state.as_ref().filter(named).or(own).map_or_else(|| DEFAULT_ON.to_owned(), Clone::clone);
    let on_states: Vec<String> = f.widgets.iter().map(|w| w.on_state.clone().unwrap_or_else(|| own(w))).collect();
    for (w, on) in f.widgets.iter_mut().zip(on_states) {
        let follows = if f.value.first() == Some(&on) { on.as_str() } else { "Off" };
        w.state.get_or_insert_with(|| follows.into());
        w.on_state = Some(on);
    }
}

/// The on state of the first widget of check box `f` that is on; the value of one without widgets.
fn state_on(f: &Field) -> Option<String> {
    if f.widgets.is_empty() {
        return f.value.first().cloned();
    }
    (0..f.widgets.len()).find(|&i| f.widget_on(i)).and_then(|i| f.widgets.get(i)?.on_state.clone())
}

/// `fields` with the check boxes that share a name joined, each at the place of its first.
pub fn joined_fields<'a>(fields: impl IntoIterator<Item = &'a Field>) -> Vec<JoinedField<'a>> {
    let mut groups: Vec<Vec<&Field>> = Vec::new();
    let mut boxes: HashMap<&str, usize> = HashMap::new();
    for f in fields {
        let place = if shares_its_name(f) { *boxes.entry(f.name.as_str()).or_insert(groups.len()) } else { groups.len() };
        match groups.get_mut(place) {
            Some(group) => group.push(f),
            None => groups.push(vec![f]),
        }
    }
    groups.iter().filter_map(|group| join(group)).collect()
}

fn join<'a>(group: &[&'a Field]) -> Option<JoinedField<'a>> {
    let (&first, others) = group.split_first()?;
    let field = if others.is_empty() { Cow::Borrowed(first) } else { Cow::Owned(join_check_boxes(first, group)) };
    Some(JoinedField { field, others: others.iter().map(|f| f.obj).collect() })
}

fn join_check_boxes(first: &Field, group: &[&Field]) -> Field {
    let mut joined = first.clone();
    if !group.iter().all(|f| f.read_only()) {
        joined.flags &= !flags::READ_ONLY;
    }
    joined.options = if group.iter().any(|f| f.button_exports().is_some()) {
        let exports = group.iter().flat_map(|f| (0..f.widgets.len()).map(|i| f.export_of(i).unwrap_or(DEFAULT_ON).to_owned()));
        exports.map(|e| (e.clone(), e)).collect()
    } else {
        Vec::new()
    };
    joined.widgets = group.iter().flat_map(|f| f.widgets.iter().cloned()).collect();
    joined
}
