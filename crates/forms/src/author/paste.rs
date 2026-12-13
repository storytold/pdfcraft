//! Paste fields copied in another document (#2543): the field, its widgets and what they refer
//! to (appearance streams and their resources), and the `/DR` fonts their default appearances
//! name, carried into this document.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use pdfcraft_cos::Lexer;

use super::copy::{Place, attach, copy_base, direct_style, field_half, own_streams, pick_widgets, put, widget_dict};
use super::look::redraw_field;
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

/// Paste field `name` of `src` (its widgets `widgets`, indices in [`Field::widgets`]; every widget
/// when empty) into `doc` on `page` (0-based), moved by `offset` in user space: a field of its own,
/// as [`paste_field`](super::paste_field) makes one within a document. It keeps its last name part
/// when `doc` has no field by it, else takes the next free one ("Text1" → "Text2").
///
/// `carry` copies what the field and its widgets refer to into `doc`. Each widget's appearance
/// streams are its own; a stream without resources gets the source's `/DR`. The `/DR` fonts the
/// default appearances name come along: one `doc` already holds under that name is shared, a
/// different one under the same name is added as `Name_1` (`_2`…) and the default appearances
/// name that. Actions that go to a page of `src` or act on its objects by reference are left out
/// (with the actions after them); ones that name fields by object name them by name, and the
/// copied field by its new one. A layer (`/OC`) is not carried. Returns the new field's name.
pub fn paste_field_from(
    doc: &mut Document,
    src: &Document,
    name: &str,
    widgets: &[usize],
    page: usize,
    offset: [f64; 2],
    carry: &mut Carry<'_>,
) -> Result<String, FormError> {
    let all = fields(src);
    let f = all.iter().find(|f| f.name == name).ok_or_else(|| FormError::NoSuchField(name.into()))?;
    let page_ref = *page_refs(doc).get(page).ok_or_else(|| FormError::Invalid(format!("page {} does not exist", page + 1)))?;
    if !offset.iter().all(|v| v.is_finite()) {
        return invalid("the offset must be a finite number");
    }
    let picked = pick_widgets(f, widgets)?;
    let new_name = pasted_name(doc, &f.name);
    let Prepared { field, kids, actions, signature, .. } = Prepared::new(src, &all, f, &picked, &new_name);
    let fonts = da_fonts(src, std::iter::once(&field).chain(kids.iter()));
    // Only a stream without resources of its own needs the form's.
    let bare = |r: &ObjRef| matches!(&*src.get(*r), Object::Stream(s) if !s.dict.contains(b"Resources"));
    let dr = match kids.iter().any(|d| look_refs(src, d).iter().any(bare)) {
        true => crate::acroform(src).and_then(|af| af.get(b"DR").cloned()).unwrap_or(Object::Null),
        false => Object::Null,
    };
    let before: HashSet<u32> = doc.object_numbers().into_iter().collect();
    let bundle = Bundle { field, kids, actions, fonts, dr };
    let mut carried = bundle.carry(doc, carry)?;
    let mut seen = HashSet::new();
    let mut mine = |r: ObjRef| !before.contains(&r.num) && seen.insert(r);
    for (d, a) in carried.kids.iter_mut().zip(carried.actions) {
        if !matches!(a, Object::Null) {
            d.set(b"A".to_vec(), a);
        }
        own_streams(doc, d, &mut mine);
        give_resources(doc, d, &carried.dr);
    }
    let af = ensure_form(doc)?;
    let renames = install_fonts(doc, af, &carried.fonts)?;
    for d in std::iter::once(&mut carried.field).chain(carried.kids.iter_mut()) {
        rename_da_font(d, &renames);
    }
    carried.field.set(b"T".to_vec(), PdfString::text(&new_name));
    let place = Place { page: page_ref, offset };
    for (d, w) in carried.kids.iter_mut().zip(&picked) {
        put(d, w, place)?;
    }
    let top = attach(doc, page_ref, carried.field, carried.kids)?;
    add_to_fields(doc, af, top)?;
    if signature {
        redraw_field(doc, &new_name)?;
    }
    if calculated(src, f.obj) {
        let co = doc.get(af).as_dict().and_then(|d| d.get(b"CO").cloned()).map(|c| doc.resolve(&c)).and_then(|c| c.as_array().cloned());
        let mut co = co.unwrap_or_default();
        co.push(Object::Ref(top));
        doc.update_dict(af, |d| d.set(b"CO".to_vec(), Object::Array(co)))?;
    }
    Ok(new_name)
}

/// A copied field and its widgets as they can go into another document, and what is left out.
struct Prepared {
    field: Dict,
    kids: Vec<Dict>,
    /// Each kid's `/A` (null where it has none).
    actions: Vec<Object>,
    signature: bool,
    left_out: LeftOut,
}

impl Prepared {
    /// Widgets `picked` of `f`, to be pasted as `new_name`.
    fn new(src: &Document, all: &[Field], f: &Field, picked: &[&Widget], new_name: &str) -> Prepared {
        let own = src.get(f.obj).as_dict().cloned().unwrap_or_default();
        let (mut field, moved) = field_half(src, f, &own, picked);
        let signature = field.name(b"FT") == Some(&b"Sig"[..]);
        form_defaults(src, &mut field);
        // A field and its only widget share one dictionary: the layer is in this half then.
        let mut layer = field.remove(b"OC").is_some();
        direct_da(src, &mut field);
        let mut cx = Detach::new(src, all, (&f.name, new_name));
        cx.actions(&mut field);
        let mut kids = Vec::new();
        let mut actions = Vec::new();
        for w in picked {
            let mut d = widget_dict(src, f, &own, w, signature, &moved);
            direct_style(src, &mut d);
            direct_da(src, &mut d);
            layer |= d.remove(b"OC").is_some();
            cx.actions(&mut d);
            // Carried on its own: the copier keeps an annotation's /A as it is.
            actions.push(d.remove(b"A").unwrap_or(Object::Null));
            kids.push(d);
        }
        Prepared { field, kids, actions, signature, left_out: LeftOut { actions: cx.dropped, layer } }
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

/// A variable-text field takes the form's default appearance and alignment along when it has
/// none of its own (ISO 32000-2 §12.7.4.3): the target form's may differ.
fn form_defaults(src: &Document, field: &mut Dict) {
    let text = matches!(field.name(b"FT"), Some(b"Tx" | b"Ch"));
    let button = field.name(b"FT") == Some(&b"Btn"[..]) && field.get(b"Ff").and_then(Object::as_int).is_some_and(|f| f & PUSH_BUTTON != 0);
    if !text && !button {
        return;
    }
    let af = crate::acroform(src);
    let keys: &[&[u8]] = if text { &[b"DA", b"Q"] } else { &[b"DA"] };
    for key in keys {
        if field.contains(key) {
            continue;
        }
        match af.as_ref().and_then(|af| af.get(key)) {
            Some(v) => field.set(key.to_vec(), (*src.resolve(v)).clone()),
            // Left out, the target form's own would apply: alignment is written as left then.
            None if *key == b"Q" => field.set(key.to_vec(), Object::Int(0)),
            None => {}
        }
    }
}

/// Each field's and widget's object → the field's full name, for actions that name fields by
/// object.
fn field_names(all: &[Field]) -> HashMap<ObjRef, String> {
    let mut names = HashMap::new();
    for f in all {
        names.insert(f.obj, f.name.clone());
        for w in &f.widgets {
            names.insert(w.obj, f.name.clone());
        }
    }
    names
}

/// Turns a pasted field's actions into ones that can go into another document, within one
/// budget of actions per paste, counting the chains it cuts.
struct Detach<'a> {
    src: &'a Document,
    names: HashMap<ObjRef, String>,
    /// The copied field's name in `src`, and the name it is pasted under.
    renamed: (&'a str, &'a str),
    /// Actions still to look at; a chain whose `/Next` lists one action many times stops here.
    budget: usize,
    /// Bytes of actions still to copy.
    bytes: usize,
    /// Chains cut: an action left out, with those after it.
    dropped: usize,
}

impl<'a> Detach<'a> {
    fn new(src: &'a Document, all: &[Field], renamed: (&'a str, &'a str)) -> Self {
        Detach { src, names: field_names(all), renamed, budget: MAX_ACTIONS, bytes: MAX_ACTION_BYTES, dropped: 0 }
    }

    /// `d`'s `/A` and `/AA` as they can go into another document ([`Self::detached`]).
    fn actions(&mut self, d: &mut Dict) {
        if let Some(a) = d.remove(b"A")
            && let Some(a) = self.detached(&a, 0)
        {
            d.set(b"A".to_vec(), a);
        }
        let Some(aa) = d.remove(b"AA").and_then(|aa| self.src.resolve(&aa).as_dict().cloned()) else { return };
        let mut out = Dict::new();
        for (trigger, a) in aa.iter() {
            if let Some(a) = self.detached(a, 0) {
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
    /// action naming fields by object names them by name, the copied field by the name it gets;
    /// one left naming none of the fields it named is left out too, as an empty list would mean
    /// every field.
    fn detached(&mut self, a: &Object, depth: usize) -> Option<Object> {
        if depth > MAX_ACTION_DEPTH || self.budget == 0 {
            self.dropped += 1;
            return None;
        }
        self.budget -= 1;
        let src = self.src;
        let held = src.resolve(a);
        if let Some(list) = held.as_array() {
            let out: Vec<Object> = list.iter().map_while(|a| self.detached(a, depth + 1)).collect();
            return (!out.is_empty()).then_some(Object::Array(out));
        }
        let action = held.as_dict()?;
        let cost = weigh_dict(action, 0);
        if cost > self.bytes {
            self.dropped += 1;
            return None;
        }
        self.bytes -= cost;
        let kind = action.get(b"S").and_then(|o| src.resolve(o).as_name().map(<[u8]>::to_vec));
        let s = kind.as_deref();
        if s.is_some_and(|s| BOUND_ACTIONS.contains(&s)) || (s == Some(b"GoTo") && goes_to_page(src, action)) {
            self.dropped += 1;
            return None;
        }
        let mut out = action.clone();
        // A structure destination names an element of the source's structure tree.
        if s == Some(b"GoTo") {
            out.remove(b"SD");
        }
        let listed = match s {
            Some(b"SubmitForm" | b"ResetForm") => Some(&b"Fields"[..]),
            Some(b"Hide") => Some(&b"T"[..]),
            _ => None,
        };
        if let Some(key) = listed
            && let Some(list) = action.get(key)
        {
            let Some(named) = self.by_name(list) else {
                self.dropped += 1;
                return None;
            };
            out.set(key.to_vec(), named);
        }
        out.remove(b"Next");
        if let Some(next) = action.get(b"Next").and_then(|next| self.detached(next, depth + 1)) {
            out.set(b"Next".to_vec(), next);
        }
        Some(Object::Dict(out))
    }

    /// The fields `list` names (one or an array of objects and names), each by its full name.
    /// Those not found are left out; `None` when that leaves none, as the action would then mean
    /// every field, whether its list includes or excludes.
    fn by_name(&self, list: &Object) -> Option<Object> {
        let held = self.src.resolve(list);
        let entries = held.as_array().cloned().unwrap_or_else(|| vec![list.clone()]);
        let mut named = Vec::new();
        for name in entries.iter().filter_map(|e| self.field_name(e)) {
            named.extend(self.pasted_names(name).into_iter().map(Object::String));
        }
        (!named.is_empty() || entries.is_empty()).then_some(Object::Array(named))
    }

    /// The full name of the field of `src` that `e` (an object or a name) means.
    fn field_name(&self, e: &Object) -> Option<PdfString> {
        let held = self.src.resolve(e);
        let by_object = e.as_ref().and_then(|r| {
            // A field that only holds other fields isn't in `names`. An annotation that isn't a
            // widget is no field: its /T is an author.
            let is_field = held.as_dict().is_some_and(|d| d.name(b"Subtype").is_none_or(|s| s == b"Widget"));
            self.names.get(&r).cloned().or_else(|| is_field.then(|| crate::read::qualified_name(self.src, r)).flatten())
        });
        by_object.map(|name| PdfString::text(&name)).or_else(|| held.as_string().cloned())
    }

    /// The names, where the field is pasted, for `name` in `src`: the copied field by the name it
    /// gets, and a field above it, which means the copied field too, by its own name and that.
    fn pasted_names(&self, name: PdfString) -> Vec<PdfString> {
        let (old, new) = self.renamed;
        match old.strip_prefix(name.to_text().as_str()) {
            Some("") => vec![PdfString::text(new)],
            Some(rest) if rest.starts_with('.') => vec![name, PdfString::text(new)],
            _ => vec![name],
        }
    }
}

/// What pasting field `name` of `src` into another document leaves out: the action chains cut
/// (see [`paste_field_from`]) and whether a widget's layer (`/OC`) is dropped.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LeftOut {
    pub actions: usize,
    pub layer: bool,
}

/// What [`paste_field_from`] would leave out of field `name` of `src`, copied with `widgets`.
pub fn left_out(src: &Document, name: &str, widgets: &[usize]) -> Result<LeftOut, FormError> {
    let all = fields(src);
    let f = all.iter().find(|f| f.name == name).ok_or_else(|| FormError::NoSuchField(name.into()))?;
    Ok(Prepared::new(src, &all, f, &pick_widgets(f, widgets)?, &f.name).left_out)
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

/// The font resource name `d`'s default appearance sets last, if it sets one.
fn da_font(d: &Dict) -> Option<Vec<u8>> {
    da_font_names(d.get(b"DA").and_then(Object::as_string)?).pop().map(|(_, name)| name)
}

/// The `/DR /Font` entries of `src` that the default appearances of `dicts` name.
fn da_fonts<'a>(src: &Document, dicts: impl Iterator<Item = &'a Dict>) -> Dict {
    let mut out = Dict::new();
    let Some(af) = crate::acroform(src) else { return out };
    let (_, fonts) = form_fonts(src, &af);
    for name in dicts.filter_map(da_font) {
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

/// `d`'s default appearance held directly, so its font can be read and renamed.
fn direct_da(src: &Document, d: &mut Dict) {
    if let Some(da) = d.get(b"DA").filter(|da| matches!(da, Object::Ref(_))).map(|da| (*src.resolve(da)).clone()) {
        d.set(b"DA".to_vec(), da);
    }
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
            && !s.dict.contains(b"Resources")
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

/// `d`'s default appearance naming the renamed fonts by their new names, the rest of it as it was.
fn rename_da_font(d: &mut Dict, renames: &HashMap<Vec<u8>, Vec<u8>>) {
    let Some(da) = d.get(b"DA").and_then(Object::as_string) else { return };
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
    d.set(b"DA".to_vec(), Object::String(out));
}

/// The pasted field's name: the source's last name part when `doc` has no field by it, else the
/// next free one counted up from it.
fn pasted_name(doc: &Document, full: &str) -> String {
    let leaf = full.rsplit('.').next().unwrap_or(full);
    let (all, tops) = (fields(doc), top_names(doc));
    let taken = tops.iter().any(|t| t == leaf) || all.iter().any(|g| g.name == leaf || g.name.starts_with(&format!("{leaf}.")));
    if leaf.trim().is_empty() || taken { free_name(&all, &tops, copy_base(leaf)) } else { leaf.to_string() }
}

/// Whether field `obj` is in `src`'s calculation order.
fn calculated(src: &Document, obj: ObjRef) -> bool {
    crate::acroform(src)
        .and_then(|af| af.get(b"CO").cloned())
        .map(|c| src.resolve(&c))
        .and_then(|c| c.as_array().cloned())
        .is_some_and(|co| co.iter().any(|o| o.as_ref() == Some(obj)))
}

#[cfg(test)]
#[path = "paste_tests.rs"]
mod tests;
