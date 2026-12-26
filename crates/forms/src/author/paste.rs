// Portions adapted from pdfcer (https://github.com/KenM76/pdfcer).
// Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.
//! Paste fields copied in another document (#2543): the field, its widgets and what they refer
//! to (appearance streams and their resources), and the `/DR` fonts their default appearances
//! name, carried into this document.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use pdfcraft_cos::Lexer;

use super::copy::{Place, attach, copy_base, direct_style, field_half, own_streams, pick_widgets, put, widget_dict};
use super::look::redraw_fields;
use super::tree::{add_to_fields, ensure_form, form_fonts, free_name, store_form_fonts, top_names};
use super::{Dict, Document, Field, FormError, ObjRef, Object, PdfString, Widget, fields, invalid, page_refs};

/// Copies a value of the source document into the target: everything it refers to, once, with
/// its references renumbered for the target.
pub type Carry<'a> = dyn FnMut(&mut Document, &Object) -> Result<Object, FormError> + 'a;

/// How long a chain of actions (`/Next`) is followed.
const MAX_ACTION_DEPTH: usize = 32;

/// How many actions one paste looks at, in all.
const MAX_ACTIONS: usize = 256;

/// The push-button bit of a button field's `/Ff` (ISO 32000-2 Table 229).
const PUSH_BUTTON: i64 = 1 << 16;

/// How many bytes of actions one paste copies, in all: an action with a large string that a
/// chain lists many times would otherwise be copied once per listing.
const MAX_ACTION_BYTES: usize = 4 << 20;

/// About how many bytes `o` takes as copied; nesting past the depth limit counts as the whole
/// budget.
fn weigh(o: &Object, depth: usize) -> usize {
    if depth > MAX_ACTION_DEPTH {
        return MAX_ACTION_BYTES;
    }
    let own = match o {
        Object::String(s) => s.bytes.len(),
        Object::Array(a) => a.iter().fold(0usize, |n, e| n.saturating_add(weigh(e, depth + 1))),
        Object::Dict(d) => return weigh_dict(d, depth),
        other => other.as_name().map_or(0, <[u8]>::len),
    };
    own.saturating_add(16)
}

fn weigh_dict(d: &Dict, depth: usize) -> usize {
    // An action's `/Next` is weighed when it is visited.
    d.iter()
        .filter(|(k, _)| depth > 0 || k.as_slice() != b"Next")
        .fold(16usize, |n, (k, v)| n.saturating_add(k.len()).saturating_add(weigh(v, depth + 1)))
}

/// Actions that act on an object of their own document by reference (a thread, a 3D view, an
/// annotation, a layer, a document part). In another document they would act on nothing, or on
/// something else.
const BOUND_ACTIONS: [&[u8]; 7] = [b"Thread", b"GoTo3DView", b"Rendition", b"Movie", b"RichMediaExecute", b"SetOCGState", b"GoToDp"];

/// Paste fields `copied` of `src` (each by full name, with its widgets: indices in
/// [`Field::widgets`], every widget when empty) into `doc` on `page` (0-based), moved by `offset`
/// in user space: each a field of its own, as [`paste_field`](super::paste_field) makes one within
/// a document. A field keeps its last name part when `doc` has no field by it, else takes the next
/// free one ("Text1" → "Text2").
///
/// `carry` copies what a field and its widgets refer to into `doc`. Each widget's appearance
/// streams are its own; a stream without resources gets the source's `/DR`. The `/DR` fonts the
/// default appearances name come along: one `doc` already holds under that name is shared, a
/// different one under the same name is added as `Name_1` (`_2`…) and the default appearances
/// name that. Actions that go to a page of `src` or act on its objects by reference are left out
/// (with the actions after them); ones that name fields by object name them by name, and a copied
/// field by the name it is pasted under. One budget of actions and of their bytes covers the whole
/// paste. A layer (`/OC`) is not carried. Returns the new fields' names, in the order of `copied`.
pub fn paste_fields_from(
    doc: &mut Document,
    src: &Document,
    copied: &[(String, Vec<usize>)],
    page: usize,
    offset: [f64; 2],
    carry: &mut Carry<'_>,
) -> Result<Vec<String>, FormError> {
    let all = fields(src);
    let picked = pick(&all, copied)?;
    let page_ref = *page_refs(doc).get(page).ok_or_else(|| FormError::Invalid(format!("page {} does not exist", page + 1)))?;
    if !offset.iter().all(|v| v.is_finite()) {
        return invalid("the offset must be a finite number");
    }
    let names = pasted_names(doc, &picked);
    let form = crate::acroform(src);
    let mut cx = Detach::new(src, &all, &picked, &names);
    let prepared: Vec<Prepared> = picked.iter().map(|(f, ws)| Prepared::new(src, form.as_ref(), f, ws, &mut cx)).collect();
    let src_fonts = form.as_ref().map(|af| form_fonts(src, af).1).unwrap_or_default();
    let src_dr = form.as_ref().and_then(|af| af.get(b"DR").cloned()).unwrap_or(Object::Null);
    let src_co = calculation_order(src, form.as_ref());
    let before: HashSet<u32> = doc.object_numbers().into_iter().collect();
    let af = ensure_form(doc)?;
    // Streams and default appearances a pasted field claimed: one claimed again (the import
    // matched it with one carried before) is copied for the later field.
    let mut seen = HashSet::new();
    let mut owners = HashMap::new();
    let (mut signatures, mut calculated) = (Vec::new(), Vec::new());
    for (i, (p, ((f, ws), new_name))) in prepared.into_iter().zip(picked.iter().zip(&names)).enumerate() {
        let Prepared { field, kids, actions, signature, .. } = p;
        let fonts = da_fonts(src, &src_fonts, std::iter::once(&field).chain(kids.iter()));
        // Only a stream without resources of its own needs the form's.
        let bare = |r: &ObjRef| matches!(&*src.get(*r), Object::Stream(s) if !has(src, s.dict.get(b"Resources")));
        let dr = match kids.iter().any(|d| look_refs(src, d).iter().any(bare)) {
            true => src_dr.clone(),
            false => Object::Null,
        };
        let bundle = Bundle { field, kids, actions, fonts, dr };
        let mut carried = bundle.carry(doc, carry)?;
        let mut mine = |r: ObjRef| !before.contains(&r.num) && seen.insert(r);
        for (d, a) in carried.kids.iter_mut().zip(carried.actions) {
            if !matches!(a, Object::Null) {
                d.set(b"A".to_vec(), a);
            }
            own_streams(doc, d, &mut mine);
            give_resources(doc, d, &carried.dr);
        }
        let renames = install_fonts(doc, af, &carried.fonts)?;
        for d in std::iter::once(&mut carried.field).chain(carried.kids.iter_mut()) {
            rename_da(doc, d, &renames, &before, (&mut owners, i));
        }
        carried.field.set(b"T".to_vec(), PdfString::text(new_name));
        let place = Place { page: page_ref, offset };
        for (d, w) in carried.kids.iter_mut().zip(ws) {
            put(d, w, place)?;
        }
        let top = attach(doc, page_ref, carried.field, carried.kids)?;
        add_to_fields(doc, af, top)?;
        if signature {
            signatures.push(new_name.as_str());
        }
        if src_co.contains(&f.obj) {
            calculated.push(Object::Ref(top));
        }
    }
    if !signatures.is_empty() {
        redraw_fields(doc, |_, f| signatures.contains(&f.name.as_str()))?;
    }
    if !calculated.is_empty() {
        let co = doc.get(af).as_dict().and_then(|d| d.get(b"CO").cloned()).map(|c| doc.resolve(&c)).and_then(|c| c.as_array().cloned());
        let mut co = co.unwrap_or_default();
        co.extend(calculated);
        doc.update_dict(af, |d| d.set(b"CO".to_vec(), Object::Array(co)))?;
    }
    Ok(names)
}

/// Each copied field of `all` and its widgets taken, in the order of `copied`.
fn pick<'a>(all: &'a [Field], copied: &[(String, Vec<usize>)]) -> Result<Vec<(&'a Field, Vec<&'a Widget>)>, FormError> {
    copied
        .iter()
        .map(|(name, widgets)| {
            let f = all.iter().find(|f| f.name == *name).ok_or_else(|| FormError::NoSuchField(name.clone()))?;
            Ok((f, pick_widgets(f, widgets)?))
        })
        .collect()
}

/// A copied field and its widgets as they can go into another document, and what is left out.
struct Prepared {
    field: Dict,
    kids: Vec<Dict>,
    /// Each kid's `/A` (null where it has none).
    actions: Vec<Object>,
    signature: bool,
    /// A widget's layer (`/OC`) is left out.
    layer: bool,
}

impl Prepared {
    /// Widgets `picked` of `f`, whose actions `cx` detaches. `form` is the source's form
    /// dictionary.
    fn new(src: &Document, form: Option<&Dict>, f: &Field, picked: &[&Widget], cx: &mut Detach<'_>) -> Prepared {
        let own = src.get(f.obj).as_dict().cloned().unwrap_or_default();
        let (mut field, moved) = field_half(src, f, &own, picked);
        direct_kind(src, &mut field);
        let signature = field.name(b"FT") == Some(&b"Sig"[..]);
        // A signature's value is someone's signature: the paste is a blank signature field.
        if signature {
            field.remove(b"V");
            field.remove(b"Lock");
        }
        form_defaults(src, form, &mut field);
        // Where a field and its only widget share one dictionary, the widget's layer is in this
        // half. On a field of its own it is no layer, but the paste may make the field and its
        // one widget one dictionary, so it goes either way.
        let merged = picked.iter().any(|w| w.obj == f.obj);
        let mut layer = field.remove(b"OC").is_some() && merged;
        cx.actions(&mut field);
        let mut kids = Vec::new();
        let mut actions = Vec::new();
        for w in picked {
            let mut d = widget_dict(src, f, &own, w, signature, &moved);
            direct_style(src, &mut d);
            layer |= d.remove(b"OC").is_some();
            cx.actions(&mut d);
            // Carried on its own: the copier keeps an annotation's /A as it is.
            actions.push(d.remove(b"A").unwrap_or(Object::Null));
            kids.push(d);
        }
        Prepared { field, kids, actions, signature, layer }
    }
}

/// What a pasted field takes from its source, carried in one go so objects it refers to more
/// than once are copied once.
struct Bundle {
    field: Dict,
    kids: Vec<Dict>,
    /// Each kid's `/A` (null where it has none).
    actions: Vec<Object>,
    /// The source's `/DR` fonts the default appearances name.
    fonts: Dict,
    /// The source's `/DR` (null where it has none).
    dr: Object,
}

impl Bundle {
    fn carry(self, doc: &mut Document, carry: &mut Carry<'_>) -> Result<Bundle, FormError> {
        let n = self.kids.len();
        let mut list = vec![Object::Dict(self.field), Object::Dict(self.fonts), self.dr];
        list.extend(self.kids.into_iter().map(Object::Dict));
        list.extend(self.actions);
        let carried = carry(doc, &Object::Array(list))?;
        let (Some(end), Some(len)) = (n.checked_add(3), n.checked_mul(2).and_then(|m| m.checked_add(3))) else {
            return invalid("too many widgets");
        };
        let Some(list) = carried.as_array().filter(|l| l.len() == len) else {
            return invalid("the copied field could not be carried into this document");
        };
        let dict = |o: Option<&Object>| o.and_then(Object::as_dict).cloned().unwrap_or_default();
        Ok(Bundle {
            field: dict(list.first()),
            fonts: dict(list.get(1)),
            dr: list.get(2).cloned().unwrap_or(Object::Null),
            kids: (3..end).map(|i| dict(list.get(i))).collect(),
            actions: (end..len).map(|i| list.get(i).cloned().unwrap_or(Object::Null)).collect(),
        })
    }
}

/// Whether `value` is there and not null: a null entry is the same as none (ISO 32000-2 §7.3.9).
fn has(doc: &Document, value: Option<&Object>) -> bool {
    value.is_some_and(|v| !matches!(*doc.resolve(v), Object::Null))
}

/// The field type (`/FT`) and flags (`/Ff`) of `field` held directly, so that they are read
/// as the source's readers read them, here and where the field is pasted.
fn direct_kind(src: &Document, field: &mut Dict) {
    for key in [&b"FT"[..], b"Ff"] {
        let Some(value) = field.get(key).filter(|v| v.as_ref().is_some()).map(|v| (*src.resolve(v)).clone()) else { continue };
        if matches!(value, Object::Null) {
            field.remove(key);
        } else {
            field.set(key.to_vec(), value);
        }
    }
}

/// A variable-text field takes the form's default appearance and alignment along when it has
/// none of its own (ISO 32000-2 §12.7.4.3): the target form's may differ. `form` is the source's
/// form dictionary.
fn form_defaults(src: &Document, form: Option<&Dict>, field: &mut Dict) {
    let kind = field.get(b"FT").and_then(|t| src.resolve(t).as_name().map(<[u8]>::to_vec));
    let text = matches!(kind.as_deref(), Some(b"Tx" | b"Ch"));
    let push = crate::read::field_flags(src, field).is_some_and(|f| i64::from(f) & PUSH_BUTTON != 0);
    let button = kind.as_deref() == Some(&b"Btn"[..]) && push;
    if !text && !button {
        return;
    }
    let keys: &[&[u8]] = if text { &[b"DA", b"Q"] } else { &[b"DA"] };
    for key in keys {
        if has(src, field.get(key)) {
            continue;
        }
        match form.and_then(|af| af.get(key)).map(|v| src.resolve(v)).filter(|v| !matches!(**v, Object::Null)) {
            Some(v) => field.set(key.to_vec(), (*v).clone()),
            // Left out, the target form's own would apply: alignment is written as left then.
            None if *key == b"Q" => field.set(key.to_vec(), Object::Int(0)),
            None => {
                field.remove(key);
            }
        }
    }
}

/// The fields in `src`'s calculation order (`form` is its form dictionary).
fn calculation_order(src: &Document, form: Option<&Dict>) -> HashSet<ObjRef> {
    let co = form.and_then(|af| af.get(b"CO")).map(|c| src.resolve(c));
    co.as_deref().and_then(Object::as_array).map(|co| co.iter().filter_map(Object::as_ref).collect()).unwrap_or_default()
}

/// What an action, or a chain of them, comes to in another document.
#[derive(Debug)]
enum Step {
    /// The action, as it can go there.
    Kept(Object),
    /// Left out, with the actions after it; counted where it was cut.
    Cut,
    /// No action: nothing to carry, nothing cut.
    NotAction,
}

impl Step {
    fn kept(self) -> Option<Object> {
        match self {
            Step::Kept(o) => Some(o),
            Step::Cut | Step::NotAction => None,
        }
    }
}

/// A field of the source that an action names by object: its full name, and whether the object
/// is one of several widgets of that field (hiding it hides only that widget).
#[derive(Clone, Copy)]
struct Named<'a> {
    name: &'a str,
    one_of_several: bool,
}

/// A copied field: its full name in the source, the name it is pasted under, and its widget when
/// it is pasted with only one.
struct Renamed<'a> {
    old: &'a str,
    new: &'a str,
    lone: Option<ObjRef>,
}

/// Turns pasted fields' actions into ones that can go into another document, within one budget
/// of actions and bytes per paste, counting the chains it cuts.
struct Detach<'a> {
    src: &'a Document,
    /// The field each field and widget object of the source is, or is a widget of.
    names: HashMap<ObjRef, Named<'a>>,
    /// The full names of the source's fields and of the fields above them.
    known: HashSet<&'a str>,
    /// The copied fields.
    renamed: Vec<Renamed<'a>>,
    /// Actions still to look at; a chain whose `/Next` lists one action many times stops here.
    budget: usize,
    /// Bytes of actions still to copy, field names written into them included.
    bytes: usize,
    /// Chains cut: an action left out, with those after it.
    dropped: usize,
    /// Scripts carried as they are.
    scripts: usize,
}

impl<'a> Detach<'a> {
    /// For fields `picked` of `all`, pasted as `names`.
    fn new(src: &'a Document, all: &'a [Field], picked: &[(&'a Field, Vec<&'a Widget>)], names: &'a [String]) -> Self {
        let mut by_object = HashMap::new();
        let mut known = HashSet::new();
        for f in all {
            let several = f.widgets.len() > 1;
            for w in f.widgets.iter().filter(|w| w.obj != f.obj) {
                by_object.insert(w.obj, Named { name: f.name.as_str(), one_of_several: several });
            }
            by_object.insert(f.obj, Named { name: f.name.as_str(), one_of_several: false });
            known.insert(f.name.as_str());
            known.extend(f.name.match_indices('.').filter_map(|(at, _)| f.name.get(..at)));
        }
        let renamed = picked
            .iter()
            .zip(names)
            .map(|((f, ws), new)| Renamed { old: f.name.as_str(), new: new.as_str(), lone: ws.first().filter(|_| ws.len() == 1).map(|w| w.obj) })
            .collect();
        Detach { src, names: by_object, known, renamed, budget: MAX_ACTIONS, bytes: MAX_ACTION_BYTES, dropped: 0, scripts: 0 }
    }

    /// `d`'s `/A` and `/AA` as they can go into another document ([`Self::detached`]).
    fn actions(&mut self, d: &mut Dict) {
        if let Some(a) = d.remove(b"A")
            && let Some(a) = self.detached(&a, 0).kept()
        {
            d.set(b"A".to_vec(), a);
        }
        let Some(aa) = d.remove(b"AA").and_then(|aa| self.src.resolve(&aa).as_dict().cloned()) else { return };
        let mut out = Dict::new();
        for (trigger, a) in aa.iter() {
            if let Some(a) = self.detached(a, 0).kept() {
                out.set(trigger.clone(), a);
            }
        }
        if !out.is_empty() {
            d.set(b"AA".to_vec(), Object::Dict(out));
        }
    }

    /// Action `a` and those after it, as they can go into another document. One that goes to a
    /// page of `src` or acts on its objects by reference is left out, with the actions after it
    /// (as when pages are copied without the page a link goes to). A submit, reset or hide
    /// action naming fields by object names them by name, a copied field by the name it gets;
    /// one left naming none of the fields it named is left out too, as an empty list would mean
    /// every field. An entry of a `/Next` list that is no action is passed over.
    fn detached(&mut self, a: &Object, depth: usize) -> Step {
        if depth > MAX_ACTION_DEPTH || self.budget == 0 {
            self.dropped += 1;
            return Step::Cut;
        }
        self.budget -= 1;
        let src = self.src;
        let held = src.resolve(a);
        if let Some(list) = held.as_array() {
            let mut out = Vec::new();
            let mut cut = false;
            for a in list {
                match self.detached(a, depth + 1) {
                    Step::Kept(a) => out.push(a),
                    Step::NotAction => {}
                    Step::Cut => {
                        cut = true;
                        break;
                    }
                }
            }
            return match (out.is_empty(), cut) {
                (false, _) => Step::Kept(Object::Array(out)),
                (true, true) => Step::Cut,
                (true, false) => Step::NotAction,
            };
        }
        let Some(action) = held.as_dict() else { return Step::NotAction };
        let cost = weigh_dict(action, 0);
        if cost > self.bytes {
            self.dropped += 1;
            return Step::Cut;
        }
        self.bytes -= cost;
        let kind = action.get(b"S").and_then(|o| src.resolve(o).as_name().map(<[u8]>::to_vec));
        let s = kind.as_deref();
        if s.is_some_and(|s| BOUND_ACTIONS.contains(&s)) || (s == Some(b"GoTo") && goes_to_page(src, action)) {
            self.dropped += 1;
            return Step::Cut;
        }
        let mut out = action.clone();
        // A structure destination names an element of the source's structure tree.
        if s == Some(b"GoTo") {
            out.remove(b"SD");
        }
        let listed = match s {
            Some(b"SubmitForm" | b"ResetForm") => Some((&b"Fields"[..], false)),
            Some(b"Hide") => Some((&b"T"[..], true)),
            _ => None,
        };
        if let Some((key, hide)) = listed
            && let Some(list) = action.get(key)
        {
            let Some(named) = self.by_name(list, hide) else {
                self.dropped += 1;
                return Step::Cut;
            };
            out.set(key.to_vec(), named);
        }
        if s == Some(b"JavaScript") {
            self.scripts += 1;
        }
        out.remove(b"Next");
        if let Some(next) = action.get(b"Next").and_then(|next| self.detached(next, depth + 1).kept()) {
            out.set(b"Next".to_vec(), next);
        }
        Step::Kept(Object::Dict(out))
    }

    /// The fields `list` names (one or an array of objects and names), each by its full name,
    /// the names charged to the byte budget. Those not found are left out; `None` when that
    /// leaves none, as the action would then mean every field, whether its list includes or
    /// excludes, or when the names run past the budget. `hide`: the list names annotations, so
    /// one widget of several can't be named by its field's name.
    fn by_name(&mut self, list: &Object, hide: bool) -> Option<Object> {
        let held = self.src.resolve(list);
        let entries = held.as_array().cloned().unwrap_or_else(|| vec![list.clone()]);
        let mut named = Vec::new();
        let mut cost = 0usize;
        for e in &entries {
            for name in self.names_for(e, hide) {
                cost = cost.saturating_add(name.bytes.len()).saturating_add(16);
                if cost > self.bytes {
                    return None;
                }
                named.push(Object::String(name));
            }
        }
        if named.is_empty() && !entries.is_empty() {
            return None;
        }
        self.bytes -= cost;
        Some(Object::Array(named))
    }

    /// The names, where the fields are pasted, for the field of `src` that `e` (an object or a
    /// name) means: none for a field `src` doesn't have.
    fn names_for(&self, e: &Object, hide: bool) -> Vec<PdfString> {
        let held = self.src.resolve(e);
        let r = e.as_ref();
        if let Some(r) = r
            && let Some(named) = self.names.get(&r)
        {
            // Hiding one widget of several by its field's name would hide them all; a copied
            // field pasted with that widget alone is named so.
            if hide && named.one_of_several && !self.renamed.iter().any(|c| c.old == named.name && c.lone == Some(r)) {
                return Vec::new();
            }
            return self.pasted_names(named.name, None);
        }
        // A field that only holds other fields isn't in `names`. An annotation that isn't a
        // widget is no field: its /T is an author.
        let is_field = held.as_dict().is_some_and(|d| d.name(b"Subtype").is_none_or(|s| s == b"Widget"));
        if let Some(name) = r.filter(|_| is_field).and_then(|r| crate::read::qualified_name(self.src, r)) {
            return self.pasted_names(&name, None);
        }
        let Some(written) = held.as_string() else { return Vec::new() };
        let name = written.to_text();
        if self.known.contains(name.as_str()) { self.pasted_names(&name, Some(written)) } else { Vec::new() }
    }

    /// The names, where the fields are pasted, for `name` in `src` (`written` as the action
    /// wrote it, if it did): a copied field by the name it gets, and a field above copied ones,
    /// which means them too, by its own name and theirs.
    fn pasted_names(&self, name: &str, written: Option<&PdfString>) -> Vec<PdfString> {
        let mut out = Vec::new();
        if !self.renamed.iter().any(|c| c.old == name) {
            out.push(written.cloned().unwrap_or_else(|| PdfString::text(name)));
        }
        for c in &self.renamed {
            if c.old.strip_prefix(name).is_some_and(|rest| rest.is_empty() || rest.starts_with('.')) {
                out.push(PdfString::text(c.new));
            }
        }
        out
    }
}

/// What pasting fields into another document leaves out, or carries as it is: the action chains
/// cut (see [`paste_fields_from`]), whether a widget's layer (`/OC`) is dropped, and how many
/// scripts are carried unchanged (a script that names fields of the source is not rewritten).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LeftOut {
    pub actions: usize,
    pub layer: bool,
    pub scripts: usize,
}

/// What [`paste_fields_from`] would leave out of fields `copied` of `src`, or carry unchanged.
pub fn left_out(src: &Document, copied: &[(String, Vec<usize>)]) -> Result<LeftOut, FormError> {
    let all = fields(src);
    let picked = pick(&all, copied)?;
    let names: Vec<String> = picked.iter().map(|(f, _)| f.name.clone()).collect();
    let form = crate::acroform(src);
    let mut cx = Detach::new(src, &all, &picked, &names);
    let mut layer = false;
    for (f, ws) in &picked {
        layer |= Prepared::new(src, form.as_ref(), f, ws, &mut cx).layer;
    }
    Ok(LeftOut { actions: cx.dropped, layer, scripts: cx.scripts })
}

/// Whether a go-to action's destination is a page of its own document, by reference.
fn goes_to_page(src: &Document, action: &Dict) -> bool {
    action.get(b"D").map(|d| src.resolve(d)).is_some_and(|d| d.as_array().and_then(|a| a.first()).and_then(Object::as_ref).is_some())
}

/// Each font name a default appearance string sets with `Tf`: where it is written (its `/`
/// included), and the name with its `#xx` escapes read.
fn da_font_names(da: &PdfString) -> Vec<(Range<usize>, Vec<u8>)> {
    let ops = pdfcraft_content::ops(&da.bytes);
    ops.filter(|op| op.is("Tf") && op.name_back(1).is_some()).filter_map(|op| last_name(&da.bytes, op.span)).collect()
}

/// The last name written in `span` of `bytes`, outside arrays and dictionaries.
fn last_name(bytes: &[u8], span: Range<usize>) -> Option<(Range<usize>, Vec<u8>)> {
    let mut lx = Lexer::new(bytes, span.start);
    let mut last = None;
    while lx.pos < span.end {
        lx.skip_ws();
        let at = lx.pos;
        match lx.object() {
            Ok(Object::Name(name)) if at < span.end => last = Some((at..lx.pos, name)),
            Ok(_) => {}
            Err(_) if skipped_whole(bytes, at, &lx) => {}
            Err(_) => lx.pos = at.saturating_add(1),
        }
    }
    last
}

/// Whether a content stream's reader goes on after all of the bad token `lx` read from `at`, as
/// `pdfcraft_content::ops` does for a long number or a deep nest, rather than inside it: reading
/// each end of one again is slow.
fn skipped_whole(bytes: &[u8], at: usize, lx: &Lexer) -> bool {
    let read = lx.pos.saturating_sub(at);
    let number = bytes.get(at).is_some_and(|b| b"+-.0123456789".contains(b));
    (number && read > 64) || (lx.too_deep() && read > 0)
}

/// The font resource name `d`'s default appearance sets last, if it sets one; an indirect one
/// as `doc` holds it.
fn da_font(doc: &Document, d: &Dict) -> Option<Vec<u8>> {
    let da = doc.resolve(d.get(b"DA")?);
    da_font_names(da.as_string()?).pop().map(|(_, name)| name)
}

/// The fonts of `fonts` (the source's `/DR /Font`) that the default appearances of `dicts` name.
fn da_fonts<'a>(src: &Document, fonts: &Dict, dicts: impl Iterator<Item = &'a Dict>) -> Dict {
    let mut out = Dict::new();
    for name in dicts.filter_map(|d| da_font(src, d)) {
        if let Some(font) = fonts.get(&name) {
            out.set(name, font.clone());
        }
    }
    out
}

/// The appearance streams of widget `w`, every state of each.
fn look_refs(doc: &Document, w: &Dict) -> Vec<ObjRef> {
    let mut refs = Vec::new();
    let Some(ap) = w.get(b"AP").and_then(|o| doc.resolve(o).as_dict().cloned()) else { return refs };
    for (_, look) in ap.iter() {
        match &*doc.resolve(look) {
            Object::Dict(states) => refs.extend(states.iter().filter_map(|(_, s)| s.as_ref())),
            _ => refs.extend(look.as_ref()),
        }
    }
    refs
}

/// A carried appearance stream without resources of its own gets the source's `/DR` (`dr`), as
/// readers fall back to it for such streams. Its streams are this widget's own by now.
fn give_resources(doc: &mut Document, w: &Dict, dr: &Object) {
    if matches!(dr, Object::Null) {
        return;
    }
    for r in look_refs(doc, w) {
        let held = doc.get(r);
        if let Object::Stream(s) = &*held
            && !has(doc, s.dict.get(b"Resources"))
        {
            let mut s = s.clone();
            s.dict.set(b"Resources".to_vec(), dr.clone());
            doc.set(r, Object::Stream(s));
        }
    }
}

/// Add the carried `fonts` to the form `af`'s `/DR /Font`. A name `doc` already gives the same
/// font stays; a font `doc` holds under another name takes that one; a name `doc` gives another
/// font is taken as the first free `Name_1`, `Name_2`… Returns the renamed: old → new.
fn install_fonts(doc: &mut Document, af: ObjRef, fonts: &Dict) -> Result<HashMap<Vec<u8>, Vec<u8>>, FormError> {
    let mut form = doc.get(af).as_dict().cloned().unwrap_or_default();
    let (dr, mut held) = form_fonts(doc, &form);
    let same = |doc: &Document, a: &Object, b: &Object| a == b || doc.resolve(a) == doc.resolve(b);
    let reserved: Vec<Vec<u8>> = fonts.iter().map(|(k, _)| k.clone()).collect();
    let mut renames = HashMap::new();
    for (name, font) in fonts.iter() {
        if held.get(name).is_some_and(|f| same(doc, f, font)) {
            continue;
        }
        let already = held.iter().find(|(_, f)| same(doc, f, font)).map(|(k, _)| k.clone());
        let to = match already {
            Some(other) => other,
            None if held.contains(name) => (1..=u32::MAX)
                .map(|n| [name.as_slice(), format!("_{n}").as_bytes()].concat())
                .find(|c| !held.contains(c) && !reserved.contains(c))
                .ok_or_else(|| FormError::Invalid("no free font resource name".into()))?,
            None => name.clone(),
        };
        if !held.contains(&to) {
            // Each font its own object (see `inline_fonts_as_objects`).
            let font = match font {
                Object::Dict(_) => Object::Ref(doc.add(font.clone())),
                other => other.clone(),
            };
            held.set(to.clone(), font);
        }
        if to != *name {
            renames.insert(name.clone(), to);
        }
    }
    store_form_fonts(doc, &mut form, dr, held);
    doc.set(af, Object::Dict(form));
    Ok(renames)
}

/// A name's bytes as a content stream writes them after the `/` (ISO 32000-2 §7.3.5).
fn written_name(bytes: &[u8]) -> String {
    let regular = |b: u8| b.is_ascii_graphic() && !b"#/%()<>[]{}".contains(&b);
    bytes.iter().map(|&b| if regular(b) { char::from(b).to_string() } else { format!("#{b:02X}") }).collect()
}

/// Default appearance `da` naming the renamed fonts by their new names, the rest of it as it was.
fn renamed_da(da: &PdfString, renames: &HashMap<Vec<u8>, Vec<u8>>) -> PdfString {
    let mut out = PdfString { bytes: Vec::with_capacity(da.bytes.len()), ..da.clone() };
    let mut from = 0;
    for (at, name) in da_font_names(da) {
        if let Some(to) = renames.get(&name) {
            out.bytes.extend_from_slice(da.bytes.get(from..at.start).unwrap_or_default());
            out.bytes.extend_from_slice(format!("/{}", written_name(to)).as_bytes());
            from = at.end;
        }
    }
    out.bytes.extend_from_slice(da.bytes.get(from..).unwrap_or_default());
    out
}

/// `d`'s default appearance naming the renamed fonts by their new names, the rest of it as it was.
#[cfg(test)]
fn rename_da_font(d: &mut Dict, renames: &HashMap<Vec<u8>, Vec<u8>>) {
    if let Some(da) = d.get(b"DA").and_then(Object::as_string) {
        let da = renamed_da(da, renames);
        d.set(b"DA".to_vec(), Object::String(da));
    }
}

/// [`renamed_da`] for carried dictionary `d` of pasted field number `field`. A default
/// appearance held in an object stays there: one carried for this field (not in `before`, and
/// first claimed by it in `owners`) is renamed in place, once, so widgets that share one string
/// still share one copy; one the target held already, or another pasted field claimed, becomes
/// `d`'s own.
fn rename_da(
    doc: &mut Document,
    d: &mut Dict,
    renames: &HashMap<Vec<u8>, Vec<u8>>,
    before: &HashSet<u32>,
    claim: (&mut HashMap<ObjRef, usize>, usize),
) {
    let (owners, field) = claim;
    let Some(da) = d.get(b"DA") else { return };
    let Some(r) = da.as_ref() else {
        if !renames.is_empty()
            && let Some(da) = da.as_string()
        {
            let da = renamed_da(da, renames);
            d.set(b"DA".to_vec(), Object::String(da));
        }
        return;
    };
    let held = doc.get(r);
    let Some(text) = held.as_string() else { return };
    match owners.get(&r) {
        _ if before.contains(&r.num) => {}
        Some(owner) if *owner == field => return,
        Some(_) => {}
        None => {
            owners.insert(r, field);
            if !renames.is_empty() {
                let da = renamed_da(text, renames);
                doc.set(r, Object::String(da));
            }
            return;
        }
    }
    let da = renamed_da(text, renames);
    d.set(b"DA".to_vec(), Object::String(da));
}

/// The names fields `picked` are pasted under: each keeps its last name part when `doc` has no
/// field by it and no field pasted before it took it, else takes the next free one counted up
/// from it.
fn pasted_names(doc: &Document, picked: &[(&Field, Vec<&Widget>)]) -> Vec<String> {
    let (all, mut tops) = (fields(doc), top_names(doc));
    let mut names = Vec::new();
    for (f, _) in picked {
        let leaf = f.name.rsplit('.').next().unwrap_or(&f.name);
        let below = format!("{leaf}.");
        let taken = tops.iter().any(|t| t == leaf) || all.iter().any(|g| g.name == leaf || g.name.starts_with(&below));
        let name = if leaf.trim().is_empty() || taken { free_name(&all, &tops, copy_base(leaf)) } else { leaf.to_string() };
        tops.push(name.clone());
        names.push(name);
    }
    names
}

#[cfg(test)]
#[path = "paste_tests.rs"]
mod tests;
