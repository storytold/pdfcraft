//! The last word on what Apply removed (#7885): an annotation or form field it took off the pages
//! and out of the form must not stay in the file. A full save writes whatever the trailer reaches
//! by any reference, and the removal steps clean only the references they know. Form actions name
//! their targets by reference too: a ResetForm or SubmitForm action's `/Fields` and a Hide
//! action's `/T` (ISO 32000-2 §12.7.6.2-3, §12.6.4.10). So does a field's `/Kids`, which can list a
//! widget or field that names no `/Parent` and so wasn't taken out. Those references are dropped
//! from every object a full save would write; any other reference that still keeps a removed
//! object refuses the redaction, naming the object that holds it.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};

use pdfcraft_cos::{Dict, Document, ObjRef, Object};

use crate::RedactError;

/// How deep objects written in place are followed looking for actions. A deeper action is left as
/// it is; the check after the cleanup still finds what it keeps.
const MAX_DEPTH: usize = 64;

/// How many actions one pass may follow and gather from the `/Next` entries of actions it drops,
/// each `/Next` entry read counting as one more. Actions shared between chains are followed once
/// per chain, so a small file can multiply them past any memory: past this, the redaction is
/// refused.
const MAX_CHAINED_ACTIONS: usize = 1 << 16;

/// Drop the references form actions and fields' `/Kids` hold to `removed`, then refuse if anything
/// else a full save would write still reaches one of them. A field whose `/Kids` held only removed
/// objects is deleted too, as the form deletes an ancestor left without kids: it would keep the
/// value of the field the redaction removed, and the structure tree's references to it go as
/// they went for the rest. A form's `/Fields` and `/CO` and a page's `/Annots` lose them too.
/// Costs one walk of the reachable objects when nothing refers to them, and a few more when
/// something does.
pub(crate) fn drop_references(doc: &mut Document, removed: &HashSet<ObjRef>) -> Result<Dropped, RedactError> {
    if removed.is_empty() {
        return Ok(Dropped::default());
    }
    let mut removed = removed.clone();
    // The fields deleted here, after the structure tree was cleaned of the rest.
    let mut emptied_fields = HashSet::new();
    let mut fields = 0;
    // Each round deletes the fields the one before left without kids, one level further up.
    for _ in 0..=MAX_DEPTH {
        let childless = drop_once(doc, &removed)?;
        let mut deleted = Vec::new();
        let mut own = HashSet::new();
        for field in childless {
            own.insert(field);
            if pdfcraft_forms::fields(doc).iter().any(|f| f.obj == field) {
                deleted.extend(crate::field_and_ancestors(doc, field));
                pdfcraft_forms::delete_field_object(doc, field)?;
                fields += 1;
            } else {
                // A field the form doesn't list (no field type of its own or inherited, say) can
                // still hold the value its removed kids inherited: it goes all the same, and the
                // next round drops the references to it.
                deleted.push(field);
            }
        }
        if deleted.is_empty() {
            break;
        }
        // An ancestor the form keeps (it has other kids) is not removed; a deleted field always is.
        let in_form = crate::kept_by_form(doc);
        for f in deleted.into_iter().filter(|f| own.contains(f) || !in_form.contains(f)) {
            removed.insert(f);
            emptied_fields.insert(f);
        }
    }
    // A tagged field (a widget the field is merged with) keeps its `/OBJR` until this.
    let tags = crate::tags::drop_object_refs(doc, &emptied_fields)?;
    refuse_kept(doc, &removed)?;
    Ok(Dropped { tags, fields })
}

/// What [`drop_references`] changed besides references: structure-tree references dropped with
/// the fields it deleted, and how many of those fields the form listed.
#[derive(Default)]
pub(crate) struct Dropped {
    pub(crate) tags: usize,
    pub(crate) fields: usize,
}

/// One pass of [`drop_references`] over the objects a full save would write: the fields whose
/// `/Kids` it emptied.
fn drop_once(doc: &mut Document, removed: &HashSet<ObjRef>) -> Result<Vec<ObjRef>, RedactError> {
    let reachable = pdfcraft_cos::reachable_objects(doc)?;
    if !removed.iter().any(|r| reachable.contains(&r.num)) {
        return Ok(Vec::new());
    }
    let mut order: Vec<u32> = reachable.into_iter().collect();
    order.sort_unstable();
    let removed: HashSet<u32> = removed.iter().map(|r| r.num).collect();
    let mut cleaner = Cleaner { doc, removed: &removed, emptied: HashMap::new(), followed: Cell::new(0), over: Cell::new(false) };
    for &num in &order {
        if let Some(d) = doc.get(ObjRef::new(num, doc.generation(num))).as_dict()
            && cleaner.acts_on_none(d)
        {
            cleaner.emptied.insert(num, d.get(b"Next").cloned());
        }
    }
    let mut changed = Vec::new();
    let mut childless = Vec::new();
    for &num in &order {
        let r = ObjRef::new(num, doc.generation(num));
        let object = doc.get(r);
        if let Some(new) = cleaner.object(&object, 0) {
            if kids(doc, &object).is_some_and(|n| n > 0) && kids(doc, &new) == Some(0) {
                childless.push(r);
            }
            changed.push((r, new));
        }
        if cleaner.over.get() {
            return Err(RedactError::Refused(
                "the form actions that run after the removed fields' own actions chain into more actions than one redaction follows".into(),
            ));
        }
    }
    // An object whose xref and header generations disagree is reached by either: replace it under
    // both, or a reference by the other one would read null and drop what it names.
    for (r, object) in changed {
        doc.set_existing(r, object)?;
    }
    Ok(childless)
}

/// How many kids a field (or page tree node) `o` lists.
fn kids(doc: &Document, o: &Object) -> Option<usize> {
    let kids = o.as_dict()?.get(b"Kids")?;
    doc.resolve(kids).as_array().map(Vec::len)
}

/// Refuse if anything a full save would write still reaches an object in `removed`, naming the
/// first object that isn't removed itself and refers to one that is (the trailer when none does).
fn refuse_kept(doc: &Document, removed: &HashSet<ObjRef>) -> Result<(), RedactError> {
    let reachable = pdfcraft_cos::reachable_objects(doc)?;
    let kept: HashSet<u32> = removed.iter().map(|r| r.num).filter(|n| reachable.contains(n)).collect();
    if kept.is_empty() {
        return Ok(());
    }
    let mut order: Vec<u32> = reachable.into_iter().filter(|n| !kept.contains(n)).collect();
    order.sort_unstable();
    for by in order {
        if let Some(still) = names(&doc.get(ObjRef::new(by, doc.generation(by))), &kept, 0) {
            return Err(RedactError::StillReferred { removed: still, by: Some(by) });
        }
    }
    let still = names(&Object::Dict(doc.trailer().clone()), &kept, 0).or_else(|| kept.iter().min().copied()).unwrap_or_default();
    Err(RedactError::StillReferred { removed: still, by: None })
}

/// Which of `targets` a full save keeps other than through the structure tree's object references
/// (`/OBJR`): those still drawn, or held by anything else. Follows what a full save follows from the
/// trailer, except an object reference's `/Obj`.
pub(crate) fn kept_past_tags(doc: &Document, targets: &HashSet<u32>) -> HashSet<u32> {
    let mut found = HashSet::new();
    if targets.is_empty() {
        return found;
    }
    let mut seen: HashSet<u32> = HashSet::new();
    let mut todo: Vec<Object> = doc.trailer().iter().map(|(_, v)| v.clone()).collect();
    while let Some(o) = todo.pop() {
        if let Object::Ref(r) = o {
            if !seen.insert(r.num) {
                continue;
            }
            if targets.contains(&r.num) {
                found.insert(r.num);
            }
            held_past_tags(&doc.get(ObjRef::new(r.num, doc.generation(r.num))), &mut todo);
        } else {
            held_past_tags(&o, &mut todo);
        }
    }
    found
}

/// Push what `o` holds onto `todo`, for [`kept_past_tags`]: everything but an object reference's
/// `/Obj`, and a stream's dictionary but not its data.
fn held_past_tags(o: &Object, todo: &mut Vec<Object>) {
    match o {
        Object::Ref(_) => todo.push(o.clone()),
        Object::Array(items) => todo.extend(items.iter().cloned()),
        Object::Dict(d) => {
            let tag = d.name(b"Type") == Some(b"OBJR");
            todo.extend(d.iter().filter(|(k, _)| !(tag && k.as_slice() == b"Obj")).map(|(_, v)| v.clone()));
        }
        Object::Stream(s) => todo.extend(s.dict.iter().map(|(_, v)| v.clone())),
        _ => {}
    }
}

/// What one pass drops: the removed objects, and the indirect actions left acting on no field.
struct Cleaner<'a> {
    doc: &'a Document,
    /// The removed objects by number: a reference under another generation reaches them too in
    /// a full save, as [`refuse_kept`] counts it.
    removed: &'a HashSet<u32>,
    /// Indirect actions that reset or submit only removed fields, by number, with their `/Next`.
    emptied: HashMap<u32, Option<Object>>,
    /// Actions gathered and `/Next` entries read so far (see [`MAX_CHAINED_ACTIONS`]).
    followed: Cell<usize>,
    /// Whether that passed [`MAX_CHAINED_ACTIONS`]: the pass stops gathering and refuses.
    over: Cell<bool>,
}

impl Cleaner<'_> {
    fn gone(&self, o: &Object) -> bool {
        o.as_ref().is_some_and(|r| self.removed.contains(&r.num))
    }

    /// Count `n` more actions gathered from dropped actions' chains: whether that is still within
    /// [`MAX_CHAINED_ACTIONS`].
    fn charge(&self, n: usize) -> bool {
        let total = self.followed.get().saturating_add(n);
        self.followed.set(total);
        if total > MAX_CHAINED_ACTIONS {
            self.over.set(true);
        }
        !self.over.get()
    }

    /// `o` without the references to removed objects it can lose, or `None` when it has none.
    /// Streams are left as they are: an action is a dictionary of its own.
    fn object(&self, o: &Object, depth: usize) -> Option<Object> {
        if depth > MAX_DEPTH {
            return None;
        }
        match o {
            Object::Array(items) => self.actions(items, depth).map(Object::Array),
            Object::Dict(d) => self.dict(d, depth).map(Object::Dict),
            _ => None,
        }
    }

    /// `items` cleaned, an action left acting on no field replaced by the actions after it, or
    /// `None` when nothing changed.
    fn actions(&self, items: &[Object], depth: usize) -> Option<Vec<Object>> {
        let mut changed = false;
        let mut out = Vec::with_capacity(items.len());
        for item in items {
            if let Some(next) = self.emptied_next(item) {
                changed = true;
                let gathered = self.successors(next.as_ref(), depth + 1);
                if !self.charge(gathered.len()) {
                    break;
                }
                out.extend(gathered);
            } else if let Some(new) = self.object(item, depth + 1) {
                changed = true;
                out.push(new);
            } else {
                out.push(item.clone());
            }
        }
        changed.then_some(out)
    }

    /// [`Self::object`] for a dictionary: an action's own targets and a field's kids, then whatever
    /// it holds in place (a `/Next` action, the actions of an `/AA` dictionary, an annotation's `/A`).
    fn dict(&self, d: &Dict, depth: usize) -> Option<Dict> {
        // An action's targets, and otherwise the lists a form, a field or a page keep them in:
        // the form's `/Fields` and `/CO`, a field's `/Kids`, a page's `/Annots`.
        let lists: &[&[u8]] = match d.name(b"S") {
            Some(b"ResetForm" | b"SubmitForm") => &[b"Fields", b"Kids"],
            Some(b"Hide") => &[b"T", b"Kids"],
            _ => &[b"Kids", b"Fields", b"CO", b"Annots"],
        };
        let mut out: Option<Dict> = None;
        for &key in lists {
            if let Some(value) = d.get(key)
                && let Some(kept) = self.list_without(value)
            {
                out.get_or_insert_with(|| d.clone()).set(key.to_vec(), kept);
            }
        }
        for (key, value) in d.iter() {
            if lists.contains(&key.as_slice()) {
                continue;
            }
            if let Some(next) = self.emptied_next(value) {
                let actions = self.successors(next.as_ref(), depth + 1);
                let out = out.get_or_insert_with(|| d.clone());
                if key.as_slice() == b"Next" && actions.len() > 1 {
                    out.set(key.clone(), Object::Array(actions));
                } else if let Some(action) = self.one_action(actions, depth) {
                    out.set(key.clone(), action);
                } else {
                    out.remove(key);
                }
            } else if let Some(new) = self.object(value, depth + 1) {
                out.get_or_insert_with(|| d.clone()).set(key.clone(), new);
            }
        }
        out
    }

    /// A list of references without those in `removed`, or `None` when it names none of them. The
    /// list is one reference or an array of them (possibly held by reference), mixed with field
    /// names, which stay. A lone removed target becomes an empty array, which names nothing:
    /// removing a Hide action's `/T` would leave it invalid.
    fn list_without(&self, value: &Object) -> Option<Object> {
        match &*self.doc.resolve(value) {
            Object::Array(items) if items.iter().any(|o| self.gone(o)) => {
                Some(Object::Array(items.iter().filter(|o| !self.gone(o)).cloned().collect()))
            }
            Object::Array(_) => None,
            _ => self.gone(value).then(|| Object::Array(Vec::new())),
        }
    }

    /// Whether `d` resets or submits only fields the redaction removed. Its `/Fields` would be
    /// empty, which readers (ours too) may take for every field, as an omitted one means (ISO
    /// 32000-2 §12.7.6.3), so the action goes and the actions after it run in its place. A list of
    /// fields to leave out (Include/Exclude flag set) loses nothing by emptying.
    fn acts_on_none(&self, d: &Dict) -> bool {
        if !matches!(d.name(b"S"), Some(b"ResetForm" | b"SubmitForm")) {
            return false;
        }
        if d.get(b"Flags").and_then(|f| self.doc.resolve(f).as_int()).is_some_and(|f| f & 1 != 0) {
            return false;
        }
        let Some(v) = d.get(b"Fields") else { return false };
        let listed = self.doc.resolve(v);
        let entries = listed.as_array().map_or(std::slice::from_ref(v), Vec::as_slice);
        !entries.is_empty() && entries.iter().all(|e| self.gone(e))
    }

    /// For an action that [`Self::acts_on_none`], held in place or by reference, its `/Next`.
    fn emptied_next(&self, o: &Object) -> Option<Option<Object>> {
        match o {
            Object::Ref(r) => self.emptied.get(&r.num).cloned(),
            Object::Dict(d) if self.acts_on_none(d) => Some(d.get(b"Next").cloned()),
            _ => None,
        }
    }

    /// The actions a `/Next` entry runs, cleaned as [`Self::actions`] cleans them.
    /// Every entry read and every action gathered is charged to [`MAX_CHAINED_ACTIONS`]; past it
    /// nothing more is gathered, and the pass refuses.
    fn successors(&self, next: Option<&Object>, depth: usize) -> Vec<Object> {
        let Some(next) = next.filter(|_| depth <= MAX_DEPTH) else { return Vec::new() };
        if !self.charge(1) {
            return Vec::new();
        }
        let items = match &*self.doc.resolve(next) {
            Object::Array(items) if self.charge(items.len()) => items.clone(),
            Object::Array(_) => return Vec::new(),
            _ => vec![next.clone()],
        };
        self.actions(&items, depth).unwrap_or(items)
    }

    /// One action that runs `actions` in order, for an entry that holds one action (`/A`, an `/AA`
    /// trigger, `/OpenAction`): the first dictionary, with the rest after its own `/Next`. What
    /// comes before it isn't an action and goes; the last entry stands alone whatever it is.
    fn one_action(&self, mut actions: Vec<Object>, depth: usize) -> Option<Object> {
        let last = actions.len().checked_sub(1)?;
        let at = actions.iter().position(|a| self.doc.resolve(a).as_dict().is_some()).unwrap_or(last);
        let rest = actions.split_off(at + 1);
        let first = actions.pop()?;
        if rest.is_empty() {
            return Some(first);
        }
        let head = self.doc.resolve(&first).as_dict().cloned()?;
        let mut head = self.dict(&head, depth + 1).unwrap_or(head);
        let mut next = match head.get(b"Next") {
            Some(n) => match &*self.doc.resolve(n) {
                Object::Array(items) => items.clone(),
                _ => vec![n.clone()],
            },
            None => Vec::new(),
        };
        next.extend(rest);
        head.set(b"Next".to_vec(), Object::Array(next));
        Some(Object::Dict(head))
    }
}

/// The first of `nums` that `o` refers to itself or through what it holds in place.
fn names(o: &Object, nums: &HashSet<u32>, depth: usize) -> Option<u32> {
    if depth > MAX_DEPTH {
        return None;
    }
    match o {
        Object::Ref(r) => nums.contains(&r.num).then_some(r.num),
        Object::Array(items) => items.iter().find_map(|item| names(item, nums, depth + 1)),
        Object::Dict(d) => d.iter().find_map(|(_, v)| names(v, nums, depth + 1)),
        Object::Stream(s) => s.dict.iter().find_map(|(_, v)| names(v, nums, depth + 1)),
        _ => None,
    }
}
