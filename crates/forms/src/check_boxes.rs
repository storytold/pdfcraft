//! Check box fields that share a name. Fields with one fully qualified name are one field (ISO
//! 32000-2 §12.7.4.2), so ticking one clears the others: filling, reset, scripts, calculation and
//! form data all read and write them joined into one here.

use std::borrow::Cow;
use std::collections::HashMap;

use super::{Document, Field, FieldKind, FormError, ObjRef, flags};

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

    /// Give every check box field of the name the `/V` written to this one.
    pub(crate) fn share_value(&self, doc: &mut Document) -> Result<(), FormError> {
        let Some(v) = doc.get(self.obj).as_dict().and_then(|d| d.get(b"V").cloned()) else { return Ok(()) };
        for &other in &self.others {
            doc.update_dict(other, |d| d.set(b"V".to_vec(), v.clone()))?;
        }
        Ok(())
    }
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
    let on = |f: &Field| (0..f.widgets.len()).find(|&i| f.widget_on(i)).and_then(|i| f.widgets.get(i)?.on_state.clone());
    let filled = |values: fn(&Field) -> &Vec<String>| group.iter().map(|f| values(f)).find(|v| !v.is_empty()).cloned().unwrap_or_default();
    let mut joined = first.clone();
    joined.value = group.iter().find_map(|f| on(f)).map_or_else(|| filled(|f| &f.value), |state| vec![state]);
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
    joined.widgets = group.iter().flat_map(|f| f.widgets.iter().cloned()).collect();
    // A box without appearances gets a state of its own, not the name of the box ticked.
    for w in &mut joined.widgets {
        w.on_state.get_or_insert_with(|| DEFAULT_ON.into());
    }
    joined
}
