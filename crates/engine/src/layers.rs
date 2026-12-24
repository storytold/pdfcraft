//! Layer (optional content) visibility: what the view shows and what printing writes.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use hayro_syntax::content::{Operator, TypedIter, ops::TypedInstruction};
use hayro_syntax::object::Object as ContentObject;
use hayro_syntax::reader::{Reader, ReaderExt};
use pdfcraft_cos::{DecodeBudget, Dict, Lexer, ObjRef, Object};
use pdfcraft_render::{Layer, LayerOp, RenderPool};

use crate::{Document, render_threads};

/// Most usage application dictionaries (`/AS` entries) that [`print_layer_states`] reads, and
/// most category names and groups it reads in all of them together (entries can share one
/// array, so the count is over every entry, not each).
const MAX_AUTO_STATES: usize = 1024;
const MAX_AUTO_ITEMS: usize = 65_536;

/// The usage dictionary entry and its state key that a `/Category` name of a usage application
/// dictionary reads when printing (ISO 32000-2 Table 101): Print, View and Export each name a
/// state of the group's own. Zoom, User and Language depend on the magnification, the user and
/// the system language, which printing doesn't fix, so they give no recommendation here.
fn print_category(name: &[u8]) -> Option<(&'static [u8], &'static [u8])> {
    match name {
        b"Print" => Some((b"Print", b"PrintState")),
        b"View" => Some((b"View", b"ViewState")),
        b"Export" => Some((b"Export", b"ExportState")),
        _ => None,
    }
}

/// The layers as they print: `layers` as shown, then the default configuration's auto state for
/// the Print event (ISO 32000-2 §8.11.4.4, Table 101). Each usage application dictionary
/// (`/AS` entry) whose `/Event` is `/Print` recommends, for each group in its `/OCGs` and each of
/// its categories ([`print_category`]), the state the group's usage dictionary gives (for the
/// Print category, `/Usage /Print /PrintState`). A group with recommendations is on only if all
/// of them, in all the entries naming it, are ON; other groups keep their state. `/Category` is
/// an array; a single name is read as one. `None` when no `/AS` entry is for printing.
pub(crate) fn print_layer_states(cos: &pdfcraft_cos::Document, layers: &[Layer]) -> Option<Vec<Layer>> {
    use pdfcraft_cos::Object;
    let root = cos.trailer().get(b"Root").map(|r| cos.resolve(r))?;
    let properties = root.as_dict()?.get(b"OCProperties").map(|p| cos.resolve(p))?;
    let config = properties.as_dict()?.get(b"D").map(|d| cos.resolve(d))?;
    let auto = config.as_dict()?.get(b"AS").map(|a| cos.resolve(a))?;
    let mut printing = false;
    let mut recommended: std::collections::HashMap<(u32, u16), bool> = std::collections::HashMap::new();
    let mut items_left = MAX_AUTO_ITEMS;
    for entry in auto.as_array()?.iter().take(MAX_AUTO_STATES) {
        let entry = cos.resolve(entry);
        let Some(entry) = entry.as_dict() else { continue };
        if entry.get(b"Event").map(|e| cos.resolve(e)).as_deref().and_then(Object::as_name) != Some(b"Print") {
            continue;
        }
        printing = true;
        let categories = entry.get(b"Category").map(|c| cos.resolve(c));
        let mut read: Vec<(&[u8], &[u8])> = Vec::new();
        let mut consider = |name: Option<&[u8]>| {
            if let Some(category) = name.and_then(print_category).filter(|c| !read.contains(c)) {
                read.push(category);
            }
        };
        match categories.as_deref() {
            Some(Object::Array(names)) => {
                let count = names.len().min(items_left);
                items_left -= count;
                names.iter().take(count).for_each(|n| consider(cos.resolve(n).as_name()));
            }
            Some(Object::Name(n)) => consider(Some(n.as_slice())),
            _ => {}
        }
        if read.is_empty() {
            continue;
        }
        let Some(groups) = entry.get(b"OCGs").map(|g| cos.resolve(g)) else { continue };
        for group in groups.as_array().into_iter().flatten() {
            let Some(left) = items_left.checked_sub(1) else { break };
            items_left = left;
            let Some(id) = group.as_ref() else { continue };
            let ocg = cos.resolve(group);
            let usage = ocg.as_dict().and_then(|g| g.get(b"Usage").map(|u| cos.resolve(u)));
            for (entry_key, state_key) in &read {
                // No state given (a Print category without `/PrintState`): no recommendation, so
                // the group is left as it is.
                let state = usage
                    .as_deref()
                    .and_then(|u| u.as_dict().and_then(|u| u.get(entry_key).map(|e| cos.resolve(e))))
                    .and_then(|e| e.as_dict().and_then(|e| e.get(state_key).map(|s| cos.resolve(s))))
                    .and_then(|s| match s.as_name() {
                        Some(b"ON") => Some(true),
                        Some(b"OFF") => Some(false),
                        _ => None,
                    });
                if let Some(on) = state {
                    let all_on = recommended.entry((id.num, id.generation)).or_insert(true);
                    *all_on = *all_on && on;
                }
            }
        }
    }
    printing.then(|| layers.iter().map(|l| Layer { visible: recommended.get(&l.id).copied().unwrap_or(l.visible), ..l.clone() }).collect())
}

/// Write `layers`' visibility into the default optional-content configuration of `cos` (a copy
/// made for printing): `/BaseState /ON`, `/ON` the visible layers, `/OFF` the hidden ones. The
/// states written are final, so what would set them again goes: the auto state (`/AS`), and the
/// layers' own `/Usage`, which some readers apply when they draw (a `/ViewState /ON` turns a layer
/// that prints off back on). The configuration's other entries (`/Order`, `/RBGroups`…) are kept.
/// A document without `/OCProperties` is left alone.
pub(crate) fn set_default_layer_state(cos: &mut pdfcraft_cos::Document, layers: &[Layer]) {
    use pdfcraft_cos::{Dict, ObjRef, Object};
    let Some(root_ref) = cos.trailer().get(b"Root").and_then(Object::as_ref) else { return };
    let Some(mut root) = cos.get(root_ref).as_dict().cloned() else { return };
    let Some(properties) = root.get(b"OCProperties").cloned() else { return };
    let Some(mut properties) = cos.resolve(&properties).as_dict().cloned() else { return };
    let mut config = properties.get(b"D").and_then(|d| cos.resolve(d).as_dict().cloned()).unwrap_or_else(Dict::new);
    let refs =
        |visible: bool| Object::Array(layers.iter().filter(|l| l.visible == visible).map(|l| Object::Ref(ObjRef::new(l.id.0, l.id.1))).collect());
    config.set(b"BaseState".to_vec(), Object::name("ON"));
    config.set(b"ON".to_vec(), refs(true));
    config.set(b"OFF".to_vec(), refs(false));
    config.remove(b"AS");
    properties.set(b"D".to_vec(), Object::Dict(config));
    root.set(b"OCProperties".to_vec(), Object::Dict(properties));
    cos.set(root_ref, Object::Dict(root));
    for layer in layers {
        let id = ObjRef::new(layer.id.0, layer.id.1);
        let Some(mut group) = cos.get(id).as_dict().cloned() else { continue };
        if group.remove(b"Usage").is_some() {
            cos.set(id, Object::Dict(group));
        }
    }
}

/// Render `doc` with the layer visibility in its `info.layers`.
pub(crate) fn use_layer_choices(doc: &mut Document) {
    let overrides: Vec<(i32, i32, bool)> = doc.info.layers.iter().map(|l| (l.id.0 as i32, l.id.1 as i32, l.visible)).collect();
    doc.config.layers = Arc::new(overrides);
    doc.config.print_layers = print_preview_layers(doc.editor.as_ref().map(|e| &e.cos), &doc.info.layers);
    doc.renderer = RenderPool::new(doc.display.clone(), render_threads(), crate::live_scripts::screen_config(doc));
}

/// The layer overrides a print preview draws with (`RenderConfig::print_layers`): the layers as
/// they print ([`print_layer_states`]), so the preview shows the page as it prints. `None` when
/// the document has no auto state for printing (or no structure to read it from).
pub(crate) fn print_preview_layers(cos: Option<&pdfcraft_cos::Document>, layers: &[Layer]) -> Option<Arc<Vec<(i32, i32, bool)>>> {
    let printed = print_layer_states(cos?, layers)?;
    Some(Arc::new(printed.iter().map(|l| (l.id.0 as i32, l.id.1 as i32, l.visible)).collect()))
}

/// Apply a set-layer-visibility action to `layers`, one change at a time, so a toggle flips the
/// state the changes before it left. Returns whether any layer ended up changed.
pub(crate) fn apply_layer_state(layers: &mut [Layer], groups: &[Vec<(u32, u16)>], changes: &[(LayerOp, (u32, u16))], preserve_rb: bool) -> bool {
    let before: Vec<bool> = layers.iter().map(|l| l.visible).collect();
    let index: std::collections::HashMap<(u32, u16), usize> = layers.iter().enumerate().map(|(i, l)| (l.id, i)).collect();
    for &(op, ocg) in changes {
        let Some(layer) = index.get(&ocg).and_then(|&i| layers.get_mut(i)) else { continue };
        let on = match op {
            LayerOp::On => true,
            LayerOp::Off => false,
            LayerOp::Toggle => !layer.visible,
        };
        layer.visible = on;
        // Turning a layer off leaves the rest of its groups alone.
        if on && preserve_rb {
            for other in groups.iter().filter(|g| g.contains(&ocg)).flatten().filter(|&&o| o != ocg) {
                if let Some(l) = index.get(other).and_then(|&i| layers.get_mut(i)) {
                    l.visible = false;
                }
            }
        }
    }
    layers.iter().zip(before).any(|(l, was)| l.visible != was)
}

/// Form XObjects drawn inside one another that [`page_layers`] follows; deeper ones are left
/// unread and the answer says so.
const MAX_FORM_DEPTH: usize = 12;
/// Depth of membership dictionaries and visibility expressions read through, and the entries read
/// in all of them for one page, so a self-referencing or enormous one costs a bounded read.
const MAX_MEMBERSHIP_DEPTH: usize = 8;
const MAX_MEMBERSHIP_ENTRIES: usize = 65_536;
const MAX_CONTENT_OPS: usize = 8 << 20;

/// The layers one page uses ([`Document::layers_on_page`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageLayers {
    /// Positions in the document's `info.layers`, in that order: the layers the page's content
    /// draws on, so the document's order and names carry over.
    pub layers: Vec<usize>,
    /// `false` when part of the page couldn't be read (a stream that wouldn't decode, content or
    /// forms past the page's allowance, forms nested too deep): a layer used only there is missing.
    pub complete: bool,
}

/// Why [`Document::layers_on_page`] gave no answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PageLayersError {
    /// The 0-based `page` isn't one of the document's `pages`.
    PageOutOfRange { page: usize, pages: usize },
    /// The document's structure can't be read (it can't be edited), so the page's content can't be either.
    Unreadable(String),
}

impl std::fmt::Display for PageLayersError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::PageOutOfRange { page, pages } => write!(f, "page {} is out of range: the document has {pages} pages", page.saturating_add(1)),
            Self::Unreadable(why) => write!(f, "the page's layers can't be read: {why}"),
        }
    }
}

impl std::error::Error for PageLayersError {}

impl Document {
    /// The layers (optional content groups) `page` (0-based) draws on, as the document's layer
    /// list ([`DocInfo::layers`](pdfcraft_render::DocInfo::layers)) has them. A layer counts when
    /// the page uses it: marked content (`/OC` with a property list), an image or form XObject it
    /// draws, a form's own content (nested forms included) or an annotation, each naming the group
    /// directly or through a membership dictionary (`/OCMD`, its groups and visibility expression).
    /// A group only declared in the resources, or on a form the page never draws, doesn't count;
    /// nor does one used only inside an annotation's appearance stream.
    pub fn layers_on_page(&self, page: usize) -> Result<PageLayers, PageLayersError> {
        let pages = self.info.pages.len();
        if page >= pages {
            return Err(PageLayersError::PageOutOfRange { page, pages });
        }
        let editor = self.editor.as_ref().ok_or_else(|| PageLayersError::Unreadable(self.read_only_reason.clone().unwrap_or_default()))?;
        let leaf = pdfcraft_model::page_at(&editor.cos, page).ok_or_else(|| PageLayersError::Unreadable("the page tree can't be read".into()))?;
        Ok(page_layers(&editor.cos, &leaf, &self.info.layers))
    }
}

/// See [`Document::layers_on_page`].
fn page_layers(cos: &pdfcraft_cos::Document, page: &pdfcraft_model::Page, layers: &[Layer]) -> PageLayers {
    page_layers_with(cos, page, layers, Limits::default()).0
}

/// What one [`page_layers_with`] read, so a test can assert how much work a page cost.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Work {
    /// Membership objects (dictionaries and arrays) resolved and read.
    pub(crate) expansions: usize,
    /// Entries charged against the page's entry allowance.
    pub(crate) entries: usize,
    /// Content operators read.
    pub(crate) ops: usize,
    #[cfg(test)]
    pub(crate) max_operands: usize,
    #[cfg(test)]
    pub(crate) membership_visits: usize,
    /// Resource scopes prepared, shared by every form that inherits them.
    pub(crate) resource_scopes: usize,
}

/// The allowances one page's read gets.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Limits {
    pub(crate) entries: usize,
    /// Content operators read, in the page's content and every form it draws together.
    pub(crate) ops: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self { entries: MAX_MEMBERSHIP_ENTRIES, ops: MAX_CONTENT_OPS }
    }
}

pub(crate) fn page_layers_with(cos: &pdfcraft_cos::Document, page: &pdfcraft_model::Page, layers: &[Layer], limits: Limits) -> (PageLayers, Work) {
    let index: HashMap<ObjRef, usize> = layers.iter().enumerate().map(|(i, l)| (ObjRef::new(l.id.0, l.id.1), i)).collect();
    let mut walk = UseWalk {
        cos,
        index: &index,
        used: BTreeSet::new(),
        forms: HashMap::new(),
        budget: DecodeBudget::page(),
        entries_left: limits.entries,
        ops_left: limits.ops,
        expanded: HashSet::new(),
        work: Work::default(),
        complete: true,
    };
    if let Some(contents) = page.dict.get(b"Contents") {
        let mut data = Vec::new();
        // The shared content decoder omits entries that do not resolve to streams.
        let mut append = |entry: &Object| {
            let Object::Stream(stream) = entry else {
                walk.complete = false;
                return;
            };
            match walk.budget.decode_with_damage(cos, stream, usize::MAX) {
                Ok((bytes, damaged)) => {
                    walk.complete &= !damaged;
                    data.extend_from_slice(&bytes);
                    data.push(b'\n');
                }
                Err(_) => walk.complete = false,
            }
        };
        match &*cos.resolve(contents) {
            Object::Array(entries) => {
                for entry in entries {
                    append(&cos.resolve(entry));
                }
            }
            entry => append(entry),
        }
        let entry = page.dict.get(b"Resources");
        let resources = DictView::new(cos, entry);
        let resources = walk.resources(resources.dict(), entry.and_then(Object::as_ref));
        walk.content(&data, &resources, 0);
    }
    if let Some(annotations) = page.dict.get(b"Annots").map(|a| cos.resolve(a)) {
        for annotation in annotations.as_array().into_iter().flatten() {
            if let Some(group) = cos.resolve(annotation).as_dict().and_then(|d| d.get(b"OC")) {
                walk.mark(group, 0);
            }
        }
    }
    (PageLayers { layers: walk.used.into_iter().collect(), complete: walk.complete }, walk.work)
}

/// Borrow a direct dictionary and hold the resolved object only for an indirect one.
enum DictView<'a> {
    Direct(Option<&'a Dict>),
    Indirect(Arc<Object>),
}

impl<'a> DictView<'a> {
    fn new(cos: &pdfcraft_cos::Document, value: Option<&'a Object>) -> Self {
        match value {
            Some(value @ Object::Ref(_)) => Self::Indirect(cos.resolve(value)),
            _ => Self::Direct(value.and_then(Object::as_dict)),
        }
    }

    fn dict(&self) -> Option<&Dict> {
        match self {
            Self::Direct(dict) => *dict,
            Self::Indirect(object) => object.as_dict(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum ResourceScope {
    Direct(usize),
    Indirect(ObjRef),
}

struct Resources<'a> {
    scope: ResourceScope,
    properties: DictView<'a>,
    xobjects: DictView<'a>,
}

enum FormRead {
    Active,
    Finished,
    /// Retry only when the form is reached at a shallower depth.
    RetryShallower(usize),
}

/// Check the operands and operator before any inline image data. The typed iterator's committed
/// offset includes tokens it skipped during recovery, so checking only the final tail misses them.
fn instruction_has_no_skipped_tokens(data: &[u8]) -> bool {
    let mut reader = Reader::new(data);
    reader.skip_white_spaces_and_comments();
    while matches!(reader.peek_byte(), Some(b'/' | b'.' | b'+' | b'-' | b'0'..=b'9' | b'[' | b'<' | b'(')) {
        if reader.read_without_context::<ContentObject<'_>>().is_none() {
            return false;
        }
        reader.skip_white_spaces_and_comments();
    }
    reader.read_without_context::<Operator<'_>>().is_some()
}

struct UseWalk<'a> {
    cos: &'a pdfcraft_cos::Document,
    index: &'a HashMap<ObjRef, usize>,
    used: BTreeSet<usize>,
    /// Forms already read, keyed by their inherited scope when they have no resources of their own.
    forms: HashMap<(ObjRef, Option<ResourceScope>), FormRead>,
    budget: DecodeBudget,
    entries_left: usize,
    ops_left: usize,
    /// Indirect membership objects already read this page.
    expanded: HashSet<ObjRef>,
    work: Work,
    complete: bool,
}

impl UseWalk<'_> {
    fn resources<'a>(&mut self, dict: Option<&'a Dict>, reference: Option<ObjRef>) -> Resources<'a> {
        self.work.resource_scopes += 1;
        Resources {
            scope: reference.map_or(ResourceScope::Direct(self.work.resource_scopes), ResourceScope::Indirect),
            properties: DictView::new(self.cos, dict.and_then(|d| d.get(b"Properties"))),
            xobjects: DictView::new(self.cos, dict.and_then(|d| d.get(b"XObject"))),
        }
    }

    /// Note the layers `content` draws on and report whether a shallower read could find more.
    fn content(&mut self, data: &[u8], resources: &Resources<'_>, depth: usize) -> bool {
        let properties = resources.properties.dict();
        let xobjects = resources.xobjects.dict();
        // The typed iterator exposes the offset after the last instruction.
        let mut ops = TypedIter::new(data);
        let mut start = 0;
        let mut retry_shallower = false;
        // Inspect the operand stack of the same tokenizer before typed dispatch discards it.
        #[cfg(test)]
        let mut raw_ops = hayro_syntax::content::UntypedIter::new(data);
        loop {
            let end = ops.committed();
            if self.complete && end != start {
                self.complete = instruction_has_no_skipped_tokens(&data[start..end]);
            }
            start = end;
            let Some(op) = ops.next() else { break };
            #[cfg(test)]
            if let Some(op) = raw_ops.next() {
                self.work.max_operands = self.work.max_operands.max(op.operands().count());
            }
            // Every operator, of the page and of every form it draws, is charged: the content a
            // page may decode is large, and a section naming a shared object still costs a lookup.
            let Some(left) = self.ops_left.checked_sub(1) else {
                self.complete = false;
                return retry_shallower;
            };
            self.ops_left = left;
            self.work.ops += 1;
            match op {
                TypedInstruction::BeginMarkedContentWithProperties(op) if op.0.as_ref() == b"OC" => {
                    match op.1 {
                        ContentObject::Name(name) => {
                            if let Some(group) = properties.and_then(|dict| dict.get(name.as_ref())) {
                                self.mark(group, 0);
                            } else {
                                self.complete = false;
                            }
                        }
                        ContentObject::Dict(dict) => {
                            // Parse the dictionary with the COS lexer to preserve indirect references.
                            match Lexer::new(dict.data(), 0).object() {
                                Ok(group @ Object::Dict(_)) => self.mark(&group, 0),
                                _ => self.complete = false,
                            }
                        }
                        _ => self.complete = false,
                    }
                }
                TypedInstruction::XObject(op) => {
                    let Some(entry) = xobjects.and_then(|dict| dict.get(op.0.as_ref())) else {
                        self.complete = false;
                        continue;
                    };
                    let object = self.cos.resolve(entry);
                    let Object::Stream(xobject) = &*object else {
                        self.complete = false;
                        continue;
                    };
                    if let Some(group) = xobject.dict.get(b"OC") {
                        self.mark(group, 0);
                    }
                    if xobject.dict.name(b"Subtype") != Some(b"Form") {
                        continue;
                    }
                    let own_entry = xobject.dict.get(b"Resources");
                    let own = DictView::new(self.cos, own_entry);
                    let own_dict = own.dict();
                    let key = entry.as_ref().map(|r| (r, own_dict.is_none().then_some(resources.scope)));
                    match key.and_then(|key| self.forms.get(&key)) {
                        Some(FormRead::Active) => {
                            // The ancestor may still hit the depth limit in a branch we skipped.
                            retry_shallower = true;
                            continue;
                        }
                        Some(FormRead::Finished) => continue,
                        Some(FormRead::RetryShallower(previous)) if depth >= *previous => {
                            retry_shallower = true;
                            continue;
                        }
                        _ => {}
                    }
                    if depth >= MAX_FORM_DEPTH {
                        self.complete = false;
                        retry_shallower = true;
                        continue;
                    }
                    if !self.budget.enter_form() {
                        self.complete = false;
                        continue;
                    }
                    let Ok((inner, damaged)) = self.budget.decode_with_damage(self.cos, xobject, usize::MAX) else {
                        self.complete = false;
                        if let Some(key) = key {
                            self.forms.insert(key, FormRead::Finished);
                        }
                        continue;
                    };
                    if let Some(key) = key {
                        self.forms.insert(key, FormRead::Active);
                    }
                    self.complete &= !damaged;
                    // A form without resources of its own draws with the ones around it.
                    let child_partial = if let Some(dict) = own_dict {
                        let own = self.resources(Some(dict), own_entry.and_then(Object::as_ref));
                        self.content(&inner, &own, depth + 1)
                    } else {
                        self.content(&inner, resources, depth + 1)
                    };
                    retry_shallower |= child_partial;
                    if let Some(key) = key {
                        self.forms.insert(key, if child_partial { FormRead::RetryShallower(depth) } else { FormRead::Finished });
                    }
                }
                _ => {}
            }
        }
        // A clean end can leave PDF whitespace or comments after the last instruction.
        let mut tail = Reader::new(&data[ops.committed()..]);
        tail.skip_white_spaces_and_comments();
        self.complete &= tail.at_end();
        retry_shallower
    }

    /// Note the layer `group` names: a group of the document, or a membership dictionary or a
    /// visibility expression array holding some. Each indirect membership object is read once for
    /// the page (what it names is in `used` from then on), however many sections, entries or
    /// arrays name it, and every entry read inside one is charged against `entries_left`, a layer
    /// among them: so what a page can make this read is bounded by the allowance, not by how
    /// often a shared object is named. A section's own naming of a group or an object already read
    /// costs nothing here (the operator count bounds those).
    fn mark(&mut self, group: &Object, depth: usize) {
        #[cfg(test)]
        {
            self.work.membership_visits += 1;
        }
        if depth == 0
            && let Object::Ref(r) = group
        {
            if let Some(&layer) = self.index.get(r) {
                self.used.insert(layer);
                return;
            }
            if self.expanded.contains(r) {
                return;
            }
        }
        if self.entries_left == 0 {
            self.complete = false;
            return;
        }
        self.entries_left -= 1;
        self.work.entries += 1;
        if let Object::Ref(r) = group {
            if let Some(&layer) = self.index.get(r) {
                self.used.insert(layer);
                return;
            }
            // Cut off by depth, it was not read: it stays unread so a shallower mention reads it.
            if depth >= MAX_MEMBERSHIP_DEPTH {
                self.complete = false;
                return;
            }
            if !self.expanded.insert(*r) {
                return;
            }
        } else if depth >= MAX_MEMBERSHIP_DEPTH {
            self.complete = false;
            return;
        }
        self.work.expansions += 1;
        let resolved = self.cos.resolve(group);
        match &*resolved {
            Object::Dict(membership) => {
                for key in [&b"OCGs"[..], b"VE"] {
                    if let Some(inner) = membership.get(key) {
                        self.mark(inner, depth + 1);
                    }
                }
            }
            Object::Array(items) => {
                for item in items {
                    if self.entries_left == 0 {
                        self.complete = false;
                        break;
                    }
                    self.mark(item, depth + 1);
                }
            }
            _ if depth == 0 => self.complete = false,
            _ => {}
        }
    }
}
