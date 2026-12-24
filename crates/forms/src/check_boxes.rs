//! Check box fields that share a name. Fields with one fully qualified name are one field (ISO
//! 32000-2 §12.7.4.2), so ticking one clears the others: filling, reset, scripts, calculation and
//! form data all read and write them joined into one here.

use std::borrow::Cow;
use std::collections::HashMap;

use super::{Document, Field, FieldKind, FormError, ObjRef, Widget, flags};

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

    /// Whether the widgets that are on are those the value names. One field's `/V` says so by
    /// itself; of several, another than the first can be on beside it.
    pub(crate) fn shows_value(&self) -> bool {
        let state = self.value.first();
        !self.is_joined() || self.widgets.iter().enumerate().all(|(i, w)| self.widget_on(i) == (w.on_state.as_ref() == state))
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

/// The longest default given to every box of a name: a state's name is short, and one long text
/// copied to each of many boxes would fill the memory.
const MAX_SHARED_DEFAULT: usize = 1024;

/// Read the check boxes that share a name with one value, the state that is on, and one default. A
/// box without appearances keeps its own value, the only sign that it is on.
pub(crate) fn share_read_values(fields: &mut [Field]) {
    let mut named: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, f) in fields.iter().enumerate().filter(|(_, f)| f.kind == FieldKind::CheckBox) {
        named.entry(f.name.as_str()).or_default().push(i);
    }
    let mut shared = Vec::new();
    for places in named.into_values().filter(|places| places.len() > 1) {
        let group: Vec<&Field> = places.iter().filter_map(|&i| fields.get(i)).collect();
        let default = first_filled(&group, |f| &f.default).filter(|d| d.iter().map(String::len).sum::<usize>() <= MAX_SHARED_DEFAULT);
        shared.push((group.iter().find_map(|f| state_on(f)), default.cloned(), places));
    }
    for (on, default, places) in shared {
        for i in places {
            let Some(f) = fields.get_mut(i) else { continue };
            if let Some(on) = on.as_ref().filter(|_| f.widgets.iter().any(|w| w.on_state.is_some())) {
                f.value = vec![on.clone()];
            }
            if let Some(default) = &default {
                f.default.clone_from(default);
            }
        }
    }
}

/// The on state of the first widget of check box `f` that is on.
fn state_on(f: &Field) -> Option<String> {
    (0..f.widgets.len()).find(|&i| f.widget_on(i)).and_then(|i| f.widgets.get(i)?.on_state.clone())
}

/// The first of the `values` of `group` that isn't empty.
fn first_filled<'a>(group: &[&'a Field], values: fn(&Field) -> &Vec<String>) -> Option<&'a Vec<String>> {
    group.iter().map(|f| values(f)).find(|v| !v.is_empty())
}

/// `fields` with the check boxes that share a name joined, each at the place of its first.
pub fn joined_fields<'a>(fields: impl IntoIterator<Item = &'a Field>) -> Vec<JoinedField<'a>> {
    let mut groups: Vec<Vec<&Field>> = Vec::new();
    let mut boxes: HashMap<&str, usize> = HashMap::new();
    for f in fields {
        let place = if f.kind == FieldKind::CheckBox { *boxes.entry(f.name.as_str()).or_insert(groups.len()) } else { groups.len() };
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
    let filled = |values| first_filled(group, values).cloned().unwrap_or_default();
    let mut joined = first.clone();
    joined.value = group.iter().find_map(|f| state_on(f)).map_or_else(|| filled(|f| &f.value), |state| vec![state]);
    joined.default = filled(|f| &f.default);
    if !group.iter().all(|f| f.read_only()) {
        joined.flags &= !flags::READ_ONLY;
    }
    joined.options = if group.iter().any(|f| f.button_exports().is_some()) {
        let export = |f: &Field, i: usize| f.export_of(i).unwrap_or(DEFAULT_ON).to_owned();
        group.iter().flat_map(|f| (0..f.widgets.len()).map(move |i| export(f, i))).map(|e| (e.clone(), e)).collect()
    } else {
        Vec::new()
    };
    joined.widgets = group.iter().flat_map(|f| f.widgets.iter().map(|w| with_state(f, w))).collect();
    joined
}

/// Widget `w` of check box `f`. One without appearances gets a state of its own, not the name of
/// the box ticked, and is on when the field has a value.
fn with_state(f: &Field, w: &Widget) -> Widget {
    let mut w = w.clone();
    if w.on_state.is_none() {
        w.on_state = Some(DEFAULT_ON.into());
        w.state = Some(if f.value.is_empty() { "Off" } else { DEFAULT_ON }.into());
    }
    w
}
