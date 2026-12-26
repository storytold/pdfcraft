//! The last word on what Apply removed (#7885): an annotation or form field it took off the pages
//! and out of the form must not stay in the file. A full save writes whatever the trailer reaches
//! by any reference, and the removal steps clean only the references they know. Form actions name
//! their targets by reference too: a ResetForm or SubmitForm action's `/Fields` and a Hide
//! action's `/T` (ISO 32000-2 §12.7.6.2-3, §12.6.4.10). So does a field's `/Kids`, which can list a
//! widget or field that names no `/Parent` and so wasn't taken out. Those references are dropped
//! from every object a full save would write; any other reference that still keeps a removed
//! object refuses the redaction, naming the object that holds it.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};

use pdfcraft_cos::{Dict, Document, ObjRef, Object};

use crate::RedactError;

/// How deep objects written in place are followed looking for actions. A deeper action is left as
/// it is; the check after the cleanup still finds what it keeps. A chain of dropped actions deeper
/// than this refuses the redaction instead: cutting it would drop the actions after it.
const MAX_DEPTH: usize = 64;

/// How many actions one redaction may follow and gather from the `/Next` entries of actions it
/// drops, each `/Next` entry read counting as one more, over all the passes of
/// [`drop_references`]. Past this, the redaction is refused.
const MAX_CHAINED_ACTIONS: usize = 1 << 16;

/// How much one redaction may copy out of the actions it drops, over all the passes of
/// [`drop_references`], each object counting [`OBJECT_SIZE`] and each byte of a string, name or
/// key one more. An indirect action it drops is rewritten once and stays shared, but the actions
/// an array held by reference lists, or a head action held by reference, are copied into each
/// entry that runs them: a small file can multiply them past any memory, so past this the
/// redaction is refused. A pass copies again what an earlier pass copied when that copy runs a
/// field a later pass deletes, so the allowance is not renewed for each pass.
pub(crate) const MAX_COPIED: usize = 1 << 24;

/// What one object counts toward [`MAX_COPIED`], about what it takes in memory.
const OBJECT_SIZE: usize = 32;

/// Drop the references form actions and fields' `/Kids` hold to `removed`, then refuse if anything
/// else a full save would write still reaches one of them. A field whose `/Kids` held only removed
/// objects is deleted too, as the form deletes an ancestor left without kids: it would keep the
/// value of the field the redaction removed, and the structure tree's references to it go as
/// they went for the rest. A form's `/Fields` and `/CO` and a page's `/Annots` lose them too.
/// `emptied` are fields whose `/Kids` the form's own deletion already emptied (see
/// [`emptied_owners`]): they go the same way. Costs one walk of the reachable objects when nothing
/// refers to them, and a few more when something does.
pub(crate) fn drop_references(doc: &mut Document, removed: &HashSet<ObjRef>, emptied: Vec<ObjRef>) -> Result<Dropped, RedactError> {
    if removed.is_empty() && emptied.is_empty() {
        return Ok(Dropped::default());
    }
    let mut removed = removed.clone();
    let mut seeds = emptied;
    // The fields deleted here, after the structure tree was cleaned of the rest.
    let mut emptied_fields = HashSet::new();
    let mut fields = 0;
    // One allowance for every round: each can copy again what the one before copied.
    let budget = Budget::default();
    // Each round deletes the fields the one before left without kids, one level further up.
    for _ in 0..=MAX_DEPTH {
        let mut childless = drop_once(doc, &removed, &budget)?;
        for seed in std::mem::take(&mut seeds) {
            if !removed.contains(&seed) && !childless.contains(&seed) {
                childless.push(seed);
            }
        }
        let listed: HashSet<ObjRef> = {
            let form = pdfcraft_forms::fields(doc);
            childless.iter().copied().filter(|c| form.iter().any(|f| f.obj == *c)).collect()
        };
        // The form takes a deleted field out of every `/Kids` that lists it, also that of a field
        // its `/Parent` doesn't name (it names none, or a stale one), which can leave that field
        // without kids that no pass here empties.
        let chains: HashSet<ObjRef> = listed.iter().flat_map(|f| crate::field_and_ancestors(doc, *f)).collect();
        let owners = listing_owners(doc, &chains)?;
        let mut deleted = Vec::new();
        let mut own = HashSet::new();
        for field in childless {
            own.insert(field);
            if listed.contains(&field) && pdfcraft_forms::fields(doc).iter().any(|f| f.obj == field) {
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
        // An ancestor the form keeps (it has other kids) is not removed; a deleted field always is,
        // and so is an ancestor left with no kids, however the form still reaches it.
        let in_form = crate::kept_by_form(doc);
        for f in deleted.into_iter().filter(|f| own.contains(f) || !in_form.contains(f) || crate::left_without_kids(doc, *f)) {
            removed.insert(f);
            emptied_fields.insert(f);
        }
        seeds = emptied_owners(doc, &owners, &removed);
    }
    // Fields still left without kids past the deepest round stay in the form: the check below
    // refuses the redaction while anything reaches them.
    removed.extend(seeds);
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
fn drop_once(doc: &mut Document, removed: &HashSet<ObjRef>, budget: &Budget) -> Result<Vec<ObjRef>, RedactError> {
    let reachable = pdfcraft_cos::reachable_objects(doc)?;
    if !removed.iter().any(|r| reachable.contains(&r.num)) {
        return Ok(Vec::new());
    }
    let mut order: Vec<u32> = reachable.into_iter().collect();
    order.sort_unstable();
    let removed: HashSet<u32> = removed.iter().map(|r| r.num).collect();
    let mut cleaner = Cleaner::new(doc, &removed, budget);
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
        // An emptied action is rewritten once where something runs it, or left for the check
        // after the cleanup, which refuses what still reaches it.
        if cleaner.emptied.contains_key(&num) {
            continue;
        }
        let r = ObjRef::new(num, doc.generation(num));
        let object = doc.get(r);
        if let Some(new) = cleaner.object(&object, 0) {
            if kids(doc, &object).is_some_and(|n| n > 0) && kids(doc, &new) == Some(0) {
                childless.push(r);
            }
            changed.push((r, new));
        }
        if cleaner.over.get() {
            let reason = if cleaner.lists_over.get() {
                "the form actions that name the removed annotations and fields share lists of what they act on, held by reference, more often or at a greater length than one redaction copies"
            } else {
                "the form actions that run after the removed fields' own actions chain into more actions, or more deeply, than one redaction follows"
            };
            return Err(RedactError::Refused(reason.into()));
        }
    }
    for (num, action) in cleaner.rewritten.into_inner() {
        changed.push((ObjRef::new(num, doc.generation(num)), action));
    }
    // An object whose xref and header generations disagree is reached by either: replace it under
    // both, or a reference by the other one would read null and drop what it names.
    for (r, object) in changed {
        doc.set_existing(r, object)?;
    }
    Ok(childless)
}

/// The objects a full save would write whose `/Kids` list one of `fields` (under any generation),
/// by field: before the form deletes `fields`, what [`emptied_owners`] checks after.
pub(crate) fn listing_owners(doc: &Document, fields: &HashSet<ObjRef>) -> Result<HashMap<u32, Vec<ObjRef>>, RedactError> {
    let mut owners: HashMap<u32, Vec<ObjRef>> = HashMap::new();
    if fields.is_empty() {
        return Ok(owners);
    }
    let nums: HashSet<u32> = fields.iter().map(|r| r.num).collect();
    for num in pdfcraft_cos::reachable_objects(doc)? {
        let r = ObjRef::new(num, doc.generation(num));
        let object = doc.get(r);
        let Some(kids) = object.as_dict().and_then(|d| d.get(b"Kids")).map(|k| doc.resolve(k)) else { continue };
        for kid in kids.as_array().into_iter().flatten().filter_map(Object::as_ref).filter(|k| nums.contains(&k.num)) {
            owners.entry(kid.num).or_default().push(r);
        }
    }
    Ok(owners)
}

/// The fields of `owners` (from [`listing_owners`]) that listed kids and list none now, other than
/// those `removed` already holds: the form's deletion of a kid takes it out of every `/Kids` that
/// lists it, also that of a field its `/Parent` doesn't name (it names none, or a stale one), but
/// leaves that field, and the value its kids inherited, in the form. In object-number order.
pub(crate) fn emptied_owners(doc: &Document, owners: &HashMap<u32, Vec<ObjRef>>, removed: &HashSet<ObjRef>) -> Vec<ObjRef> {
    let found: HashSet<ObjRef> = owners.values().flatten().copied().filter(|o| !removed.contains(o) && crate::left_without_kids(doc, *o)).collect();
    let mut emptied: Vec<ObjRef> = found.into_iter().collect();
    emptied.sort_unstable_by_key(|o| o.num);
    emptied
}

/// How many kids a field (or page tree node) `o` lists.
fn kids(doc: &Document, o: &Object) -> Option<usize> {
    let kids = o.as_dict()?.get(b"Kids")?;
    doc.resolve(kids).as_array().map(Vec::len)
}

/// Refuse if anything a full save would write still reaches an object in `removed`, naming the
/// first object that isn't removed itself and refers to one that is (the trailer when none does).
pub(crate) fn refuse_kept(doc: &Document, removed: &HashSet<ObjRef>) -> Result<(), RedactError> {
    let reachable = pdfcraft_cos::reachable_objects(doc)?;
    let kept: HashSet<u32> = removed.iter().map(|r| r.num).filter(|n| reachable.contains(n)).collect();
    if kept.is_empty() {
        return Ok(());
    }
    let mut order: Vec<u32> = reachable.into_iter().filter(|n| !kept.contains(n)).collect();
    order.sort_unstable();
    for by in order {
        if let Some(still) = names(&doc.get(ObjRef::new(by, doc.generation(by))), &kept) {
            return Err(RedactError::StillReferred { removed: still, by: Some(by) });
        }
    }
    let still = names(&Object::Dict(doc.trailer().clone()), &kept).or_else(|| kept.iter().min().copied()).unwrap_or_default();
    Err(RedactError::StillReferred { removed: still, by: None })
}

/// Which of `targets` a full save keeps other than through the structure tree's object references
/// (`/OBJR`): those still drawn, or held by anything else. Follows what a full save follows from the
/// trailer, except an object reference's `/Obj`, and only references of a generation the file
/// accepts for their slot. Each object is read in place, once.
pub(crate) fn kept_past_tags(doc: &Document, targets: &HashSet<u32>) -> HashSet<u32> {
    let mut found = HashSet::new();
    if targets.is_empty() {
        return found;
    }
    let mut seen: HashSet<u32> = HashSet::new();
    let mut todo: Vec<ObjRef> = Vec::new();
    for (_, v) in doc.trailer().iter() {
        refs_past_tags(v, &mut todo);
    }
    while let Some(r) = todo.pop() {
        // A reference of a generation the file doesn't accept for that slot reads as null, and a
        // full save writes it as null: it keeps nothing, and must not stop the tags going.
        if seen.contains(&r.num) || !doc.accepted_generations(r.num).contains(&r.generation) {
            continue;
        }
        seen.insert(r.num);
        if targets.contains(&r.num) {
            found.insert(r.num);
        }
        refs_past_tags(&doc.get(ObjRef::new(r.num, doc.generation(r.num))), &mut todo);
    }
    found
}

/// Push the references `o` holds onto `todo`, for [`kept_past_tags`]: all of them but an object
/// reference's `/Obj`, and those of a stream's dictionary but not its data.
fn refs_past_tags(o: &Object, todo: &mut Vec<ObjRef>) {
    let mut inside = vec![o];
    while let Some(o) = inside.pop() {
        match o {
            Object::Ref(r) => todo.push(*r),
            Object::Array(items) => inside.extend(items.iter()),
            Object::Dict(d) => {
                let tag = d.name(b"Type") == Some(b"OBJR");
                inside.extend(d.iter().filter(|(k, _)| !(tag && k.as_slice() == b"Obj")).map(|(_, v)| v));
            }
            Object::Stream(s) => inside.extend(s.dict.iter().map(|(_, v)| v)),
            _ => {}
        }
    }
}

/// What the passes of one redaction have spent of [`MAX_CHAINED_ACTIONS`] and [`MAX_COPIED`].
#[derive(Default)]
struct Budget {
    /// Actions gathered and `/Next` entries read so far.
    followed: Cell<usize>,
    /// How much has been copied so far.
    copied: Cell<usize>,
}

/// What one pass drops: the removed objects, and the indirect actions left acting on no field.
struct Cleaner<'a> {
    doc: &'a Document,
    /// The removed objects by number: a reference under another generation reaches them too in
    /// a full save, as [`refuse_kept`] counts it.
    removed: &'a HashSet<u32>,
    /// Indirect actions that reset or submit only removed fields, by number, with their `/Next`.
    emptied: HashMap<u32, Option<Object>>,
    /// What each of those runs in its place, worked out once ([`Self::stand_in`]): nothing, or a
    /// reference, to the one action it runs or to itself rewritten as the actions it runs; with how
    /// much deeper than the action its chain of dropped actions went.
    stand_ins: RefCell<HashMap<u32, (Option<Object>, usize)>>,
    /// The deepest `/Next` entry [`Self::successors`] has read in the stand-in being worked out.
    deepest: Cell<usize>,
    /// The emptied actions rewritten in place, written over them after the pass: every entry that
    /// ran one keeps its reference, so it stays shared.
    rewritten: RefCell<HashMap<u32, Object>>,
    /// The emptied actions whose stand-in is being worked out: a chain that comes back to one of
    /// them ends there.
    working: RefCell<HashSet<u32>>,
    /// What this redaction's passes have spent so far, this one included.
    budget: &'a Budget,
    /// Whether a limit was passed: [`MAX_CHAINED_ACTIONS`], [`MAX_COPIED`], or a chain of dropped
    /// actions deeper than [`MAX_DEPTH`]. The pass stops gathering and refuses.
    over: Cell<bool>,
    /// Whether that limit was [`MAX_COPIED`] passed copying a list of targets held by reference.
    lists_over: Cell<bool>,
}

impl<'a> Cleaner<'a> {
    fn new(doc: &'a Document, removed: &'a HashSet<u32>, budget: &'a Budget) -> Self {
        Self {
            doc,
            removed,
            emptied: HashMap::new(),
            stand_ins: RefCell::default(),
            deepest: Cell::new(0),
            rewritten: RefCell::default(),
            working: RefCell::default(),
            budget,
            over: Cell::new(false),
            lists_over: Cell::new(false),
        }
    }

    fn gone(&self, o: &Object) -> bool {
        o.as_ref().is_some_and(|r| self.removed.contains(&r.num))
    }

    /// Count `n` more actions gathered from dropped actions' chains: whether that is still within
    /// [`MAX_CHAINED_ACTIONS`].
    fn charge(&self, n: usize) -> bool {
        let total = self.budget.followed.get().saturating_add(n);
        self.budget.followed.set(total);
        if total > MAX_CHAINED_ACTIONS {
            self.over.set(true);
        }
        !self.over.get()
    }

    /// Count a copy of `items` and everything written in place inside them toward [`MAX_COPIED`]:
    /// whether that is still within it. Stops reading once it isn't.
    fn charge_copy<'o>(&self, items: impl IntoIterator<Item = &'o Object>) -> bool {
        let mut todo: Vec<&Object> = items.into_iter().collect();
        while let Some(o) = todo.pop() {
            if self.over.get() {
                break;
            }
            let bytes = match o {
                Object::String(s) => s.bytes.len(),
                Object::Name(n) => n.len(),
                Object::Array(items) => {
                    todo.extend(items.iter());
                    0
                }
                Object::Dict(d) => {
                    todo.extend(d.iter().map(|(_, v)| v));
                    d.iter().map(|(k, _)| k.len()).sum()
                }
                _ => 0,
            };
            let total = self.budget.copied.get().saturating_add(OBJECT_SIZE).saturating_add(bytes);
            self.budget.copied.set(total);
            if total > MAX_COPIED {
                self.over.set(true);
            }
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
            if let Some(gathered) = self.replaced(item, depth) {
                changed = true;
                if self.over.get() {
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
            if let Some(actions) = self.replaced(value, depth) {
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
    /// removing a Hide action's `/T` would leave it invalid. A list held by reference is copied
    /// into each holder, which many holders can share: each copy is charged to [`MAX_COPIED`]
    /// first, and past it nothing is copied and the pass refuses.
    fn list_without(&self, value: &Object) -> Option<Object> {
        match &*self.doc.resolve(value) {
            Object::Array(items) if items.iter().any(|o| self.gone(o)) => {
                if value.as_ref().is_some() && !self.charge_copy(items) {
                    self.lists_over.set(true);
                    return None;
                }
                Some(Object::Array(items.iter().filter(|o| !self.gone(o)).cloned().collect()))
            }
            Object::Array(_) => None,
            _ => self.gone(value).then(|| Object::Array(Vec::new())),
        }
    }

    /// Whether `d` resets or submits only fields the redaction removed. Its `/Fields` would be
    /// empty, which readers (ours too) may take for every field, as an omitted one means (ISO
    /// 32000-2 §12.7.6.3), so the action goes and the actions after it run in its place. An entry
    /// that names no field (`null`, a number, a reference to nothing named) is no target: a list
    /// left with only such entries reads as empty too. A list of fields to leave out
    /// (Include/Exclude flag set) loses nothing by emptying.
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
        entries.iter().any(|e| self.gone(e)) && entries.iter().all(|e| self.gone(e) || !self.names_a_field(e))
    }

    /// Whether `e`, an entry of a `/Fields` list, names a field as the form reads it: a field name,
    /// or a reference to one, or to a field or widget with a partial name (`/T`) of its own or above
    /// it through `/Parent`. Each step is resolved as the reader resolves it, an object that is only
    /// a reference to another followed to that one, and a `/Parent` that isn't a dictionary ends the
    /// chain, as an absent one does.
    fn names_a_field(&self, e: &Object) -> bool {
        let text = |o: &Object| matches!(o, Object::String(_) | Object::Name(_));
        let Some(mut at) = e.as_ref() else { return text(e) };
        if text(&self.doc.resolve(e)) {
            return true;
        }
        let mut seen = HashSet::new();
        while seen.len() <= MAX_DEPTH && seen.insert(at) {
            let object = self.doc.resolve(&Object::Ref(at));
            let Some(d) = object.as_dict() else { return false };
            if d.get(b"T").is_some_and(|t| text(&self.doc.resolve(t))) {
                return true;
            }
            match d.reference(b"Parent").filter(|p| self.doc.get(*p).as_dict().is_some()) {
                Some(p) => at = p,
                None => return false,
            }
        }
        false
    }

    /// For an action that [`Self::acts_on_none`], held in place or by reference, the actions that
    /// run in its place; `None` for anything else, and for an indirect one rewritten in place,
    /// whose references stay as they are.
    fn replaced(&self, o: &Object, depth: usize) -> Option<Vec<Object>> {
        match o {
            Object::Ref(r) if self.emptied.contains_key(&r.num) => match self.stand_in(r.num, depth) {
                Some(same) if same == *o => None,
                stand_in => Some(stand_in.into_iter().collect()),
            },
            Object::Dict(d) if self.acts_on_none(d) => {
                let gathered = self.successors(d.get(b"Next"), depth + 1);
                self.charge(gathered.len());
                Some(gathered)
            }
            _ => None,
        }
    }

    /// What indirect action `num`, which [`Self::acts_on_none`], runs in its place, worked out once
    /// however many entries run it: nothing, the one action it runs (by reference), or a reference
    /// to itself, rewritten as the actions it runs. Copying those into every entry instead would let
    /// a small file that runs one action from many places fill any memory.
    fn stand_in(&self, num: u32, depth: usize) -> Option<Object> {
        let known = self.stand_ins.borrow().get(&num).cloned();
        if let Some((known, below)) = known {
            // Worked out from a shallower entry, the chain may be too deep from this one.
            let reach = depth.saturating_add(below);
            self.deepest.set(self.deepest.get().max(reach));
            if reach > MAX_DEPTH {
                self.over.set(true);
            }
            return known;
        }
        // A chain that comes back to an action it is still inside ends there.
        if !self.working.borrow_mut().insert(num) {
            return None;
        }
        let outer = self.deepest.replace(depth);
        let next = self.emptied.get(&num).and_then(Option::as_ref);
        let actions = self.successors(next, depth + 1);
        self.charge(actions.len());
        let stand_in = match self.one_action(actions, depth) {
            Some(Object::Ref(r)) => Some(Object::Ref(r)),
            Some(action) => {
                self.rewritten.borrow_mut().insert(num, action);
                Some(Object::Ref(ObjRef::new(num, self.doc.generation(num))))
            }
            None => None,
        };
        self.working.borrow_mut().remove(&num);
        let below = self.deepest.get().saturating_sub(depth);
        self.deepest.set(outer.max(self.deepest.get()));
        self.stand_ins.borrow_mut().insert(num, (stand_in.clone(), below));
        stand_in
    }

    /// The actions a `/Next` entry runs, cleaned as [`Self::actions`] cleans them.
    /// Every entry read is charged to [`MAX_CHAINED_ACTIONS`] and every copy to [`MAX_COPIED`]; past
    /// either, or deeper than [`MAX_DEPTH`], nothing more is gathered and the pass refuses: cutting
    /// the chain would drop the actions after it.
    fn successors(&self, next: Option<&Object>, depth: usize) -> Vec<Object> {
        let Some(next) = next else { return Vec::new() };
        self.deepest.set(self.deepest.get().max(depth));
        if depth > MAX_DEPTH {
            self.over.set(true);
            return Vec::new();
        }
        if !self.charge(1) {
            return Vec::new();
        }
        let items = match &*self.doc.resolve(next) {
            Object::Array(items) if self.charge(items.len()) && self.charge_copy(items) => items.clone(),
            Object::Array(_) => return Vec::new(),
            _ if !self.charge_copy([next]) => return Vec::new(),
            _ => vec![next.clone()],
        };
        self.actions(&items, depth).unwrap_or(items)
    }

    /// Whether `a` is a dictionary or refers to one, as this pass leaves it.
    fn is_dict(&self, a: &Object) -> bool {
        match a.as_ref().and_then(|r| self.rewritten.borrow().get(&r.num).map(|o| o.as_dict().is_some())) {
            Some(rewritten) => rewritten,
            None => self.doc.resolve(a).as_dict().is_some(),
        }
    }

    /// The dictionary `a` is or refers to, as this pass leaves it: an emptied action it rewrote
    /// reads as rewritten.
    fn dict_of(&self, a: &Object) -> Option<Dict> {
        if let Some(r) = a.as_ref()
            && let Some(rewritten) = self.rewritten.borrow().get(&r.num)
        {
            return rewritten.as_dict().cloned();
        }
        self.doc.resolve(a).as_dict().cloned()
    }

    /// [`Self::charge_copy`] for the dictionary `a` is or refers to, as this pass leaves it, its
    /// keys included.
    fn charge_dict_of(&self, a: &Object) -> bool {
        if let Some(r) = a.as_ref()
            && let Some(rewritten) = self.rewritten.borrow().get(&r.num)
        {
            return self.charge_copy([rewritten]);
        }
        let resolved = self.doc.resolve(a);
        self.charge_copy([&*resolved])
    }

    /// One action that runs `actions` in order, for an entry that holds one action (`/A`, an `/AA`
    /// trigger, `/OpenAction`): the first dictionary, with the rest after its own `/Next`. What
    /// comes before it isn't an action and goes; the last entry stands alone whatever it is.
    fn one_action(&self, mut actions: Vec<Object>, depth: usize) -> Option<Object> {
        let last = actions.len().checked_sub(1)?;
        let at = actions.iter().position(|a| self.is_dict(a)).unwrap_or(last);
        let rest = actions.split_off(at + 1);
        let first = actions.pop()?;
        if rest.is_empty() {
            return Some(first);
        }
        // A head held by reference is copied here, its keys too, and so is a `/Next` list it holds
        // by reference: each is charged before it is copied.
        if first.as_ref().is_some() && !self.charge_dict_of(&first) {
            return None;
        }
        let head = self.dict_of(&first)?;
        let mut head = self.dict(&head, depth + 1).unwrap_or(head);
        let mut next = match head.get(b"Next") {
            Some(n) => match &*self.doc.resolve(n) {
                // Written in place, `dict` above cleaned it.
                Object::Array(items) if n.as_ref().is_none() => items.clone(),
                // Held by reference, it is cleaned here, as `successors` cleans one.
                Object::Array(items) if self.charge(items.len()) && self.charge_copy(items) => {
                    self.actions(items, depth + 1).unwrap_or_else(|| items.clone())
                }
                Object::Array(_) => return None,
                _ => vec![n.clone()],
            },
            None => Vec::new(),
        };
        next.extend(rest);
        head.set(b"Next".to_vec(), Object::Array(next));
        Some(Object::Dict(head))
    }
}

/// The first of `nums` that `o` refers to itself or through what it holds in place, however deeply: a
/// full save follows a reference at any depth, so a holder it keeps a removed object through is
/// named, not taken for the trailer.
fn names(o: &Object, nums: &HashSet<u32>) -> Option<u32> {
    let mut inside = vec![o];
    while let Some(o) = inside.pop() {
        let start = inside.len();
        match o {
            Object::Ref(r) if nums.contains(&r.num) => return Some(r.num),
            Object::Array(items) => inside.extend(items.iter()),
            Object::Dict(d) => inside.extend(d.iter().map(|(_, v)| v)),
            Object::Stream(s) => inside.extend(s.dict.iter().map(|(_, v)| v)),
            _ => {}
        }
        // Reversed on the stack, so entries are read in order.
        inside[start..].reverse();
    }
    None
}
