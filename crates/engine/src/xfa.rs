//! XFA scripting in the engine: a form's scripted events (initialize and calculate on open,
//! exit, validate and calculate after a field changes, click for buttons) run through
//! [`pdfcraft_js::xfa`] over the live form tree [`pdfcraft_xfa::form_tree`] builds, and what
//! they change or ask for is applied here: values go to the fields (and so to the datasets),
//! presence and access changes become overrides kept in the PDF, added or removed rows change
//! the datasets, and any of those lays the form out again.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use pdfcraft_js::xfa::{UnkeptSoms, XfaDoc, XfaEffect, XfaEvent, XfaKind, XfaNode, XfaProp, XfaProps};
use pdfcraft_js::xfa_session::{Script, XfaSession};
use pdfcraft_xfa::model::{Prop, Props, Template};
use pdfcraft_xfa::{FormNode, LiveForm, NodeKind, ScriptEvent};

use crate::js::JsOutput;
use crate::js::Request;

/// Most scripts run for one event (calculates of a whole form, say).
const MAX_SCRIPTS_PER_EVENT: usize = 2_000;
/// Most times the form is laid out again for one event (a script adding rows in a loop).
const MAX_RELAYOUTS_PER_EVENT: usize = 50;
/// Most message boxes, console lines and errors kept for one event.
const MAX_ALERTS_PER_EVENT: usize = 100;
const MAX_CONSOLE_PER_EVENT: usize = 1_000;
const MAX_ERRORS_PER_EVENT: usize = 100;
/// Most resets one event carries out, each a scan of the whole form: consecutive
/// `xfa.host.resetData` calls are applied together, in one scan, and count once.
pub(crate) const MAX_RESETS_PER_EVENT: usize = 1_000;

/// Time the scripts of one event may take in all before the rest are skipped: opening (and
/// the calculations every change runs) is held tighter than a click.
const OPEN_BUDGET_MS: u64 = 3_000;
const EVENT_BUDGET_MS: u64 = 5_000;

/// Engine limits for one script: initialize, calculate and validate scripts run without the
/// user asking (on open, on every change), so they get fewer loop iterations than a click.
fn limits_for(activity: &str) -> pdfcraft_js::Limits {
    match activity {
        "click" | "change" | "exit" | "enter" => pdfcraft_js::Limits::default(),
        _ => pdfcraft_js::Limits { loop_iterations: 100_000, recursion: 64 },
    }
}

/// Longest one script may run before it is abandoned (it can't be interrupted, only left
/// behind): scripts that run unasked are held tighter than a click's.
fn timeout_for(activity: &str) -> std::time::Duration {
    std::time::Duration::from_millis(match activity {
        "click" | "change" | "exit" | "enter" => 3_000,
        _ => 1_000,
    })
}

/// Requests only a click may make (anything else asking is noted and ignored).
fn click_only(e: &XfaEffect) -> Option<&'static str> {
    match e {
        XfaEffect::Print => Some("print"),
        XfaEffect::SaveAs => Some("save"),
        XfaEffect::LaunchUrl(_) => Some("open a link"),
        XfaEffect::OpenAttachment { .. } => Some("open an attached file"),
        XfaEffect::ShowPanel(_) => Some("show a side panel"),
        XfaEffect::SetFocus(_) => Some("move the focus"),
        _ => None,
    }
}

/// A wall clock where there is one (not in the browser build, where the script and relayout
/// caps alone bound an event).
#[derive(Clone, Copy)]
struct Clock {
    #[cfg(not(target_arch = "wasm32"))]
    started: std::time::Instant,
    budget_ms: u64,
    /// Time the scripts spent waiting for the user: not counted.
    waited: std::time::Duration,
}

impl Clock {
    fn start(budget_ms: u64) -> Self {
        Clock {
            #[cfg(not(target_arch = "wasm32"))]
            started: std::time::Instant::now(),
            budget_ms,
            waited: std::time::Duration::ZERO,
        }
    }

    /// Leave `waited` out of the time spent: the time the scripts waited for the user isn't theirs.
    fn extend(&mut self, waited: std::time::Duration) {
        self.waited = self.waited.saturating_add(waited);
    }

    fn spent(&self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.started.elapsed().saturating_sub(self.waited) >= std::time::Duration::from_millis(self.budget_ms)
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (self.budget_ms, self.waited);
            false
        }
    }
}

/// What the scripts of an event changed in the form (for the note opening leaves).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Changes {
    pub values: usize,
    pub rows: usize,
    pub visibility: usize,
    /// Properties scripts set (colours, borders, fonts, tooltips, validations).
    pub properties: usize,
}

impl Changes {
    pub fn is_empty(&self) -> bool {
        self.values == 0 && self.rows == 0 && self.visibility == 0 && self.properties == 0
    }

    /// "3 values, 1 row" — what changed, for a note.
    pub fn describe(&self) -> String {
        let mut parts = Vec::new();
        let n = |k: usize, one: &str, many: &str| format!("{k} {}", if k == 1 { one } else { many });
        if self.values > 0 {
            parts.push(n(self.values, "field value", "field values"));
        }
        if self.rows > 0 {
            parts.push(n(self.rows, "added or removed row", "added or removed rows"));
        }
        if self.visibility > 0 {
            parts.push(n(self.visibility, "shown, hidden or locked object", "shown, hidden or locked objects"));
        }
        if self.properties > 0 {
            parts.push(n(self.properties, "changed property", "changed properties"));
        }
        parts.join(", ")
    }
}

/// What a run of the form's scripts shares with the edit around it.
pub(crate) struct XfaRun<'a> {
    pub page_count: usize,
    pub out: &'a mut JsOutput,
    /// The datasets stream this edit already wrote, replaced in place by later writes.
    pub datasets: Option<pdfcraft_cos::ObjRef>,
    /// A script ran past its time limit and was abandoned: the form's scripts should stay off.
    pub ran_away: bool,
    /// Whether the viewer highlights form fields, for `app.runtimeHighlight`.
    pub highlight: bool,
    /// What every time limit of the scripts is multiplied by (the event's budget, the engine's
    /// start and each script's own): 1, unless the session was given another
    /// ([`crate::Session::with_xfa_time_scale`]).
    pub time_scale: u32,
    /// The answers to the event's message boxes.
    pub answers: XfaAnswers,
    /// The form was laid out again: its pages, widgets and fields were replaced, so the edit
    /// must rebuild the document's page and field lists, not only refresh their values.
    pub relaid: bool,
    /// A script removed a repeat instance, so one of its SOM paths may now name another instance.
    pub instances_removed: &'a mut Vec<String>,
}

/// The answers to one event's message boxes (`xfa.host.messageBox`, `$host.messageBox`,
/// `app.alert`): its click script and the calculations after it take them in order, each
/// script starting after the ones the scripts before it took. Past them, a message box asks the
/// user when `prompts` is set (an app's button click, run on a worker:
/// [`crate::Session::start_javascript_target`]), and otherwise gets its buttons' safe default.
#[derive(Clone, Debug, Default)]
pub(crate) struct XfaAnswers {
    /// The answers, in order (`None`: closed without picking a button).
    pub given: Vec<Option<String>>,
    /// Message boxes the event's scripts have shown so far.
    pub used: usize,
    /// Where the scripts' questions go, for the viewer to ask.
    #[cfg(not(target_arch = "wasm32"))]
    pub prompts: Option<std::sync::mpsc::Sender<crate::js::InteractiveEvent>>,
    /// Questions the event has asked, across the script sessions it uses
    /// ([`XfaSession::with_prompts`]).
    #[cfg(not(target_arch = "wasm32"))]
    pub asked: Arc<std::sync::atomic::AtomicUsize>,
}

/// The script engine's copies of a form's property trees, by the address of the tree each was
/// made from: made the first time a script of the form needs one, then shared by every later
/// script and event of that form. They are kept in the form's template
/// ([`pdfcraft_xfa::model::TemplateCache`]), so they go with it when the form is closed, and
/// the lock is the form's own. Each entry holds a weak reference to its tree, which keeps the
/// address from being reused while the entry exists; entries whose tree is gone (a tree of a
/// copy of the template, such as one with a script's overrides applied) are dropped each time
/// the map is used.
type PropsCopies = HashMap<usize, (std::sync::Weak<Props>, Arc<XfaProps>)>;
type PropsCache = std::sync::Mutex<PropsCopies>;

/// The form's map of copies, with the entries of trees that are gone dropped; `None` only when
/// the template's cache holds something else. A poisoned lock only means a panic elsewhere
/// while it was held: the map is still a valid memo.
fn props_copies(tpl: &Template) -> Option<std::sync::MutexGuard<'_, PropsCopies>> {
    let mut copies = tpl.cache.get_or_init(PropsCache::default)?.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    copies.retain(|_, (tree, _)| tree.strong_count() > 0);
    Some(copies)
}

/// The copy made of `p`, if there is one.
fn copy_of(copies: &PropsCopies, p: &Arc<Props>) -> Option<Arc<XfaProps>> {
    let (tree, copy) = copies.get(&(Arc::as_ptr(p) as usize))?;
    (std::sync::Weak::as_ptr(tree) == Arc::as_ptr(p) && tree.strong_count() > 0).then(|| Arc::clone(copy))
}

/// The script engine's copy of the template's property tree `p`.
fn convert_props(p: &Props) -> XfaProps {
    fn prop(p: &Prop, depth: usize) -> XfaProp {
        XfaProp {
            tag: p.tag.clone(),
            attrs: p.attrs.clone(),
            // Shared, not copied: a validation's script can be long.
            text: p.text.clone(),
            // The parser keeps 8 levels; this bounds the walk whatever builds the tree.
            children: if depth > 64 { Vec::new() } else { p.children.iter().map(|c| prop(c, depth + 1)).collect() },
        }
    }
    XfaProps { attrs: p.attrs.clone(), elements: p.elements.iter().map(|e| prop(e, 0)).collect() }
}

/// The live form node `n` of the form whose template is `tpl`, with its descendants, as the
/// script engine's snapshot of it; the property trees are the form's shared copies
/// ([`PropsCopies`]), not copied again. The map is locked only to look copies up and to add the
/// ones made (outside the lock) for trees met for the first time.
fn to_js(n: &FormNode, tpl: &Template) -> XfaNode {
    fn trees<'a>(n: &'a FormNode, out: &mut HashMap<usize, &'a Arc<Props>>, depth: usize) {
        out.entry(Arc::as_ptr(&n.props) as usize).or_insert(&n.props);
        // The template's tree too, for instances an instance manager adds (see
        // `XfaNode::template_props`), when the form keeps changes for this one.
        if !Arc::ptr_eq(&n.props, &n.template_props) {
            out.entry(Arc::as_ptr(&n.template_props) as usize).or_insert(&n.template_props);
        }
        if depth <= 256 {
            n.children.iter().for_each(|c| trees(c, out, depth + 1));
        }
    }
    let mut needed = HashMap::new();
    trees(n, &mut needed, 0);
    let mut found: HashMap<usize, Arc<XfaProps>> = HashMap::with_capacity(needed.len());
    let missing: Vec<&Arc<Props>> = {
        let copies = props_copies(tpl);
        needed
            .iter()
            .filter_map(|(&key, p)| match copies.as_ref().and_then(|c| copy_of(c, p)) {
                Some(copy) => {
                    found.insert(key, copy);
                    None
                }
                None => Some(*p),
            })
            .collect()
    };
    if !missing.is_empty() {
        let made: Vec<(&Arc<Props>, Arc<XfaProps>)> = missing.into_iter().map(|p| (p, Arc::new(convert_props(p)))).collect();
        let mut copies = props_copies(tpl);
        for (p, copy) in made {
            let key = Arc::as_ptr(p) as usize;
            // Another thread may have made one meanwhile: keep the first.
            let copy = match copies.as_mut() {
                Some(c) => copy_of(c, p).unwrap_or_else(|| {
                    c.insert(key, (Arc::downgrade(p), Arc::clone(&copy)));
                    copy
                }),
                None => copy,
            };
            found.insert(key, copy);
        }
    }
    to_js_with(n, &found, 0)
}

fn to_js_with(n: &FormNode, copies: &HashMap<usize, Arc<XfaProps>>, depth: usize) -> XfaNode {
    let copy = |p: &Arc<Props>| copies.get(&(Arc::as_ptr(p) as usize)).cloned().unwrap_or_else(|| Arc::new(convert_props(p)));
    XfaNode {
        name: n.name.clone(),
        som: n.som.clone(),
        kind: n.kind.map(|k| match k {
            NodeKind::Subform => XfaKind::Subform,
            NodeKind::Field => XfaKind::Field,
            NodeKind::ExclGroup => XfaKind::ExclGroup,
            NodeKind::Draw => XfaKind::Draw,
            NodeKind::Area => XfaKind::Area,
        }),
        value: n.value.clone(),
        numeric: n.numeric,
        presence: n.presence.clone(),
        access: n.access.clone(),
        repeatable: n.repeatable,
        occur_min: n.occur_min,
        occur_max: n.occur_max,
        index: n.index,
        children: if depth > 256 { Vec::new() } else { n.children.iter().map(|c| to_js_with(c, copies, depth + 1)).collect() },
        props: copy(&n.props),
        template_props: (!Arc::ptr_eq(&n.props, &n.template_props)).then(|| copy(&n.template_props)),
        formatted: n.display_picture.as_deref().and_then(|p| pdfcraft_xfa::formatted_value(p, &n.value)),
        changed: Arc::from([]),
    }
}

/// Give each node of the snapshot `n` the keys of the property changes `ov` keeps for it
/// ([`XfaNode::changed`]), so the script engine leaves out a write the form would refuse.
fn mark_changed(n: &mut XfaNode, ov: &pdfcraft_xfa::Overrides, depth: usize) {
    if ov.props().is_empty() {
        return;
    }
    if let Some(sets) = ov.props().get(&n.som) {
        n.changed = sets.keys().cloned().collect();
    }
    if depth <= 256 {
        n.children.iter_mut().for_each(|c| mark_changed(c, ov, depth + 1));
    }
}

/// The names of a run of `resetData` calls, applied together: each name once, in the order
/// first given. A call without names resets the whole form, which takes in every other.
#[derive(Default)]
struct ResetRun {
    names: Vec<String>,
    /// `names` as a set, so adding a name costs the same however many there are (a script
    /// may pass hundreds of thousands).
    seen: HashSet<String>,
    whole: bool,
    /// The `resetData` calls this run holds.
    calls: usize,
}

impl ResetRun {
    fn add(&mut self, names: &[String]) {
        self.calls += 1;
        if self.whole {
            return;
        }
        if names.is_empty() {
            self.whole = true;
            self.names.clear();
            self.seen.clear();
            return;
        }
        for n in names {
            if self.seen.insert(n.clone()) {
                self.names.push(n.clone());
            }
        }
    }

    /// A call that will not be applied (the event's resets are spent): counted, its names
    /// left unprepared.
    fn skip(&mut self) {
        self.calls += 1;
    }

    /// The names to reset; none for the whole form.
    fn names(&self) -> &[String] {
        if self.whole { &[] } else { &self.names }
    }
}

/// The resets one event may still carry out, and the `resetData` calls it left undone. A run
/// of consecutive calls is one scan of the form and counts once against
/// [`MAX_RESETS_PER_EVENT`] (which holds where the clock can't, in the browser); a run past
/// that, or past the event's time budget, is skipped whole, and the event says so.
#[derive(Default)]
struct ResetBudget {
    scans: usize,
    /// Calls skipped past [`MAX_RESETS_PER_EVENT`].
    over_count: usize,
    /// Calls skipped because the clock was spent, and its budget then (the clock is swapped
    /// before the event ends).
    timed_out: usize,
    budget_ms: Option<u64>,
}

impl ResetBudget {
    /// Is the event out of resets: past the count, or (`late`) past its time budget?
    fn spent(&self, late: bool) -> bool {
        late || self.scans >= MAX_RESETS_PER_EVENT
    }

    /// May a run of `calls` consecutive resets scan the form? If not, its calls are counted as
    /// skipped, for [`Self::report`].
    fn admit(&mut self, calls: usize, late: bool, budget_ms: u64) -> bool {
        if late {
            self.timed_out += calls;
            self.budget_ms = Some(budget_ms);
            false
        } else if self.scans >= MAX_RESETS_PER_EVENT {
            self.over_count += calls;
            false
        } else {
            self.scans += 1;
            true
        }
    }

    /// The event's errors for the calls left undone.
    fn report(&self, errors: &mut Vec<String>) {
        if self.over_count > 0 {
            errors.push(format!(
                "Resets were skipped: more than {MAX_RESETS_PER_EVENT} resets were asked for; {} more resets were skipped, and the scripts' other changes were kept",
                self.over_count
            ));
        }
        if let (true, Some(ms)) = (self.timed_out > 0, self.budget_ms) {
            errors.push(format!(
                "The form's scripts were stopped: the scripts took more than {} seconds; {} more resets were skipped",
                ms / 1000,
                self.timed_out
            ));
        }
    }
}

/// The SOM paths of the live form's fields under `n`, at most 64 levels deep, into `out`.
fn field_soms(n: &FormNode, out: &mut HashSet<String>, depth: usize) {
    if depth > 64 {
        return;
    }
    if n.kind == Some(NodeKind::Field) {
        out.insert(n.som.clone());
    }
    for c in &n.children {
        field_soms(c, out, depth + 1);
    }
}

/// The subform or other container at SOM path `som` in the live form under `n` (fields are
/// skipped), searched at most 64 levels deep.
fn find_container<'a>(n: &'a FormNode, som: &str, depth: usize) -> Option<&'a FormNode> {
    if depth > 64 {
        return None;
    }
    if n.som == som && n.kind != Some(NodeKind::Field) {
        return Some(n);
    }
    n.children.iter().find_map(|c| find_container(c, som, depth + 1))
}

/// Whether the node and every container above it are eligible for event processing.
fn has_active_node(n: &FormNode, som: &str, depth: usize) -> bool {
    depth <= 64 && n.presence != "inactive" && (n.som == som || n.children.iter().any(|c| has_active_node(c, som, depth + 1)))
}

/// One past the highest number a live object named `name` has in the container at
/// `parent_som` (0 with none): how many data nodes of that name hold everything shown, an
/// instance taking the data node of its number. The container's content includes what its
/// unnamed subforms and areas hold: they are live nodes with the container's own path (XFA
/// 3.3, "Transparent Nodes", p. 94), and the rows inside one are the container's rows.
fn end_number(root: &FormNode, parent_som: &str, name: &str) -> usize {
    fn walk(p: &FormNode, name: &str, depth: usize, end: &mut usize) {
        if depth > 64 {
            return;
        }
        for c in &p.children {
            if c.name == name {
                *end = (*end).max(c.index.saturating_add(1));
            } else if c.som == p.som && matches!(c.kind, Some(NodeKind::Subform | NodeKind::Area)) {
                walk(c, name, depth + 1, end);
            }
        }
    }
    let parent = if parent_som.is_empty() { Some(root) } else { find_container(root, parent_som, 0) };
    let mut end = 0;
    if let Some(p) = parent {
        walk(p, name, 0, &mut end);
    }
    end
}

/// An instance SOM (`…table[0].row[2]`) split into its parent's data path (areas left out,
/// see [`pdfcraft_xfa::data_path`]) and SOM, its name and its index.
fn split_instance(tpl: &Template, som: &str) -> Option<(pdfcraft_xfa::DataPath, String, String, usize)> {
    let mut path = pdfcraft_xfa::data_path(tpl, som);
    let (name, index) = path.pop()?;
    let parent_som = som.rsplit_once('.').map(|(p, _)| p).unwrap_or("").to_string();
    Some((path, parent_som, name, index))
}

/// The final layout index, which can differ from the index of the bound data node.
fn indexed_som_tail(som: &str) -> Option<(&str, usize)> {
    let (prefix, index) = som.strip_suffix(']')?.rsplit_once('[')?;
    Some((prefix, index.parse().ok()?))
}

/// Keep a queued SOM target on the same occurrence after each preceding removal.
pub(crate) fn som_after_removals(som: &str, removals: impl IntoIterator<Item = impl AsRef<str>>) -> Option<String> {
    let mut target = Some(som.to_owned());
    for removed in removals {
        let (prefix, index) = indexed_som_tail(removed.as_ref())?;
        shift_som_after_removal(&mut target, prefix, index);
    }
    target
}

/// Adjust a pending target when a sibling is deleted and its later instances are renumbered.
fn shift_som_after_removal(target: &mut Option<String>, prefix: &str, removed: usize) {
    let Some((index, suffix)) = target
        .as_deref()
        .and_then(|som| som.strip_prefix(prefix)?.strip_prefix('[')?.split_once(']'))
        .and_then(|(i, tail)| Some((i.parse::<usize>().ok()?, tail)))
    else {
        return;
    };
    if index == removed {
        *target = None;
    } else if index > removed {
        *target = Some(format!("{prefix}[{}]{suffix}", index - 1));
    }
}

/// A SOM path without its indexes (`form.page1.qty`), for matching names scripts pass.
fn plain_som(som: &str) -> String {
    let mut out = String::with_capacity(som.len());
    let mut skip = false;
    for c in som.chars() {
        match c {
            '[' => skip = true,
            ']' => skip = false,
            _ if !skip => out.push(c),
            _ => {}
        }
    }
    out
}

/// The names a script passed to a reset (`qty`, `page1.qty`, `xfa.form.form.page1.qty`, or a
/// container such as `table`), indexed, so matching an object against them costs the same
/// however many names there are.
struct ResetTargets {
    /// Each name's steps without indexes, joined by `.`.
    wants: HashSet<String>,
    /// The most steps of a name.
    longest: usize,
}

impl ResetTargets {
    fn new(names: &[String]) -> Self {
        let mut wants = HashSet::new();
        let mut longest = 0;
        for name in names {
            let n = plain_som(name.trim());
            let n = n.strip_prefix("xfa.form.").or_else(|| n.strip_prefix("$form.")).unwrap_or(&n);
            let steps: Vec<&str> = n.split('.').filter(|s| !s.is_empty()).collect();
            if !steps.is_empty() {
                longest = longest.max(steps.len());
                wants.insert(steps.join("."));
            }
        }
        ResetTargets { wants, longest }
    }

    /// Does a name name this SOM or one of its ancestors: is it a run of the SOM's steps? The
    /// runs are looked up, at most [`Self::longest`] steps each, so the work depends on the
    /// SOM's depth and not on how many names there are.
    fn matches(&self, som: &str) -> bool {
        let plain = plain_som(som);
        let have: Vec<&str> = plain.split('.').filter(|s| !s.is_empty()).collect();
        for start in 0..have.len() {
            let mut run = String::new();
            for (k, step) in have.iter().skip(start).take(self.longest).enumerate() {
                if k > 0 {
                    run.push('.');
                }
                run.push_str(step);
                if self.wants.contains(&run) {
                    return true;
                }
            }
        }
        false
    }
}

/// A generated field as the runner tracks it: kind, value and on state.
#[derive(Clone)]
struct FieldInfo {
    kind: pdfcraft_forms::FieldKind,
    value: Vec<String>,
    on_state: String,
    /// List boxes that take several values (one per line in the data).
    multi: bool,
    /// Radio groups: each button's on state and SOM path (each button of an XFA radio group is a
    /// field of its own, with scripts of its own).
    buttons: Vec<(String, String)>,
}

/// The generated fields of `doc`, by name, as the runner tracks them.
fn field_infos(doc: &pdfcraft_cos::Document) -> HashMap<String, FieldInfo> {
    // The SOM path a widget or field records for its XFA object.
    let som_of = |obj: pdfcraft_cos::ObjRef| {
        let object = doc.get(obj);
        object.as_dict()?.get(pdfcraft_xfa::SOM_KEY).map(|s| doc.resolve(s))?.as_string().map(|s| s.to_text())
    };
    pdfcraft_forms::fields(doc)
        .into_iter()
        .map(|f| {
            let on_state = f.widgets.first().and_then(|w| w.on_state.clone()).unwrap_or_else(|| "1".into());
            let multi = f.kind == pdfcraft_forms::FieldKind::List && f.has(pdfcraft_forms::flags::MULTI_SELECT);
            let buttons = if f.kind == pdfcraft_forms::FieldKind::Radio {
                f.widgets.iter().filter_map(|w| Some((w.on_state.clone()?, som_of(w.obj)?))).collect()
            } else {
                Vec::new()
            };
            (f.name, FieldInfo { kind: f.kind, value: f.value, on_state, multi, buttons })
        })
        .collect()
}

/// The data text of a field's value.
fn data_text(info: &FieldInfo) -> String {
    match info.kind {
        pdfcraft_forms::FieldKind::CheckBox => {
            if info.value.is_empty() {
                String::new()
            } else {
                info.on_state.clone()
            }
        }
        _ => info.value.join("\n"),
    }
}

/// Runs the scripts of one event (opening, a change, a click) against one document: what
/// they change is kept in memory (data, field values, overrides) and written once, when the
/// event ends or the form has to be laid out again.
struct Runner<'a, 'b> {
    doc: &'a mut pdfcraft_cos::Document,
    tpl: &'a Template,
    run: &'a mut XfaRun<'b>,
    clock: Clock,
    runs: usize,
    skipped: usize,
    /// The resets this event carried out, and the `resetData` calls it left undone.
    resets: ResetBudget,
    relayouts: usize,
    relayouts_skipped: bool,
    /// The form was laid out again since its layout:ready scripts last ran: they run once more
    /// when the event ends.
    laid_out: bool,
    /// Lay the form out once, when the event ends, rather than after every script that changed
    /// its structure (opening: see [`on_open`]).
    defer_relayout: bool,
    /// A deferred layout is owed.
    relayout_owed: bool,
    dropped_output: usize,
    truncated_warned: bool,
    data: Option<pdfcraft_xfa::DataNode>,
    ov: pdfcraft_xfa::Overrides,
    ov_dirty: bool,
    /// Scripts changed properties since the form was last laid out: it is laid out once more
    /// when the event ends (properties change how the form looks, which later scripts don't
    /// read, so one layout serves every change of the event).
    restyle_pending: bool,
    /// A property change was refused because the form holds as many as it may (noted once).
    props_full: bool,
    pending: Vec<pdfcraft_xfa::DataOp>,
    pending_removals: Vec<(pdfcraft_xfa::DataPath, String)>,
    /// Field values to write, by name (the last wins).
    field_changes: std::collections::BTreeMap<String, Vec<String>>,
    by_som: Option<HashMap<String, String>>,
    objects_by_som: HashMap<String, pdfcraft_cos::ObjRef>,
    focus_requests: Vec<(usize, Option<String>)>,
    /// Widget names by the data node they bind to (built with `by_som`).
    by_path: Option<HashMap<pdfcraft_xfa::DataPath, Vec<String>>>,
    fields: Option<HashMap<String, FieldInfo>>,
    /// The live form as last built; dropped when a script changed the form.
    cached: Option<LiveForm>,
    /// `cached` as the scripts get it, made once and sent to each script until the live form
    /// changes in any way (a value too): the script engine reuses what it built from it.
    js_root: Option<Arc<XfaNode>>,
    /// Property changes made since `js_root` was built, handed to each later script with it, so
    /// a write needs no new copy of the form (at most [`MAX_PENDING_PROPS`], holding at most
    /// [`MAX_PENDING_PROP_BYTES`]; past either the copy is made again).
    pending_props: Vec<pdfcraft_js::xfa::XfaPropSet>,
    /// The bytes `pending_props` holds (the path, property and value of each).
    pending_bytes: usize,
    /// The script engine for this event: one thread for all its scripts, each run in a fresh
    /// context on the form as it is then (`cached`, kept up to date in place for values and
    /// rebuilt when the structure changed).
    session: Option<XfaSession>,
    changes: Changes,
    /// Fields the layout numbers (a field whose own layout:ready script puts a page number in
    /// it): while layout:ready scripts run, a value written to one is dropped, so each page keeps
    /// the number the layout gave it.
    numbered: HashSet<String>,
    /// A field embedded in rich text (a floating field) took a new value since the form was
    /// last laid out: the text that shows it is laid out again when the event ends.
    embedded_changed: bool,
}

impl<'a, 'b> Runner<'a, 'b> {
    /// A runner for one event on `doc` and its template, its scripts sharing `budget_ms`.
    fn new(doc: &'a mut pdfcraft_cos::Document, tpl: &'a Template, run: &'a mut XfaRun<'b>, budget_ms: u64) -> Self {
        let data = pdfcraft_xfa::data_of(doc);
        let ov = pdfcraft_xfa::overrides_of(doc, tpl);
        let budget_ms = budget_ms.saturating_mul(u64::from(run.time_scale));
        Runner {
            doc,
            tpl,
            run,
            clock: Clock::start(budget_ms),
            runs: 0,
            skipped: 0,
            resets: ResetBudget::default(),
            relayouts: 0,
            relayouts_skipped: false,
            laid_out: false,
            defer_relayout: false,
            relayout_owed: false,
            dropped_output: 0,
            truncated_warned: false,
            data,
            ov,
            ov_dirty: false,
            restyle_pending: false,
            props_full: false,
            pending: Vec::new(),
            pending_removals: Vec::new(),
            field_changes: Default::default(),
            by_som: None,
            objects_by_som: HashMap::new(),
            focus_requests: Vec::new(),
            by_path: None,
            fields: None,
            cached: None,
            js_root: None,
            pending_props: Vec::new(),
            pending_bytes: 0,
            session: None,
            changes: Changes::default(),
            numbered: HashSet::new(),
            embedded_changed: false,
        }
    }

    /// The live form no longer matches the data (its structure changed): rebuilt for the next
    /// script.
    fn invalidate(&mut self) {
        self.cached = None;
        self.js_root = None;
    }

    /// A property change for the scripts that follow in this event: with the copy of the form
    /// they are given, rather than in a new copy of it, up to [`MAX_PENDING_PROPS`] changes
    /// and [`MAX_PENDING_PROP_BYTES`] of them.
    fn pend_prop(&mut self, som: &str, path: &str, attr: Option<&str>, value: &str, copied: bool) {
        if self.js_root.is_none() {
            return;
        }
        let bytes = [som.len(), path.len(), attr.map_or(0, str::len), value.len()].into_iter().fold(self.pending_bytes, usize::saturating_add);
        if self.pending_props.len() >= MAX_PENDING_PROPS || bytes > MAX_PENDING_PROP_BYTES {
            self.js_root = None;
            return;
        }
        self.pending_bytes = bytes;
        self.pending_props.push(pdfcraft_js::xfa::XfaPropSet {
            som: som.to_string(),
            path: path.to_string(),
            attr: attr.map(str::to_string),
            value: value.to_string(),
            copied,
        });
    }

    /// The script engine for this event. Its scripts ask the template which SOM paths name an
    /// object it makes once, as [`Runner::set_property`] does, so a script's property write to
    /// any other object is refused there before it is read back.
    fn session(&mut self) -> &mut XfaSession {
        let (page_count, highlight, scale, tpl) = (self.run.page_count, self.run.highlight, self.run.time_scale, self.tpl);
        #[cfg(not(target_arch = "wasm32"))]
        let (prompts, asked) = (self.run.answers.prompts.clone(), Arc::clone(&self.run.answers.asked));
        self.session.get_or_insert_with(|| {
            let paths = pdfcraft_xfa::SomPaths::of(tpl);
            let unkept = UnkeptSoms::new(move |som| !paths.made_once(som));
            let session = XfaSession::new(XfaDoc { file_name: String::new(), page: 0, page_count, highlight, unkept }).with_time_scale(scale);
            #[cfg(not(target_arch = "wasm32"))]
            let session = match prompts {
                Some(p) => session.with_prompts(p, asked),
                None => session,
            };
            session
        })
    }

    /// Give the object at `som` the value `text` in the data and in the live form (refreshed
    /// in place, as the tree builder would set it; a value changes nothing else, so the tree
    /// is not rebuilt for it).
    fn value_op(&mut self, som: &str, path: pdfcraft_xfa::DataPath, text: String) {
        let op = pdfcraft_xfa::DataOp::Value { path, text };
        self.data.get_or_insert_with(Default::default).apply(&op);
        self.pending.push(op);
        // The value changes in the live form below: the scripts' copy is made again.
        self.js_root = None;
        let refreshed = match self.cached.as_mut() {
            Some(live) => pdfcraft_xfa::refresh_value(&mut live.root, self.tpl, self.data.as_ref(), som).is_some(),
            None => true,
        };
        if !refreshed {
            self.invalidate();
        }
    }

    fn live(&mut self) -> &LiveForm {
        if self.cached.is_none() {
            let uses = pdfcraft_xfa::page_area_uses(self.doc, self.tpl);
            let live = pdfcraft_xfa::form_tree_paged(self.tpl, self.data.as_ref(), &self.ov, &uses);
            #[cfg(test)]
            counts::bump(&counts::TREES);
            if live.truncated && !self.truncated_warned {
                self.truncated_warned = true;
                self.error(format!(
                    "The form exceeded a limit on its objects ({}), scripted events (20000), or stored values and event text (64 MiB); scripts may see incomplete data",
                    pdfcraft_xfa::MAX_FORM_NODES
                ));
            }
            self.cached = Some(live);
        }
        self.cached.get_or_insert_with(Default::default)
    }

    fn by_som(&mut self) -> &HashMap<String, String> {
        if self.by_som.is_none() {
            let mut by_som = HashMap::new();
            self.objects_by_som.clear();
            for (som, (name, object)) in pdfcraft_xfa::field_objects_by_som(self.doc) {
                self.objects_by_som.insert(som.clone(), object);
                by_som.insert(som, name);
            }
            let mut by_path: HashMap<pdfcraft_xfa::DataPath, Vec<String>> = HashMap::new();
            for (som, name) in &by_som {
                by_path.entry(pdfcraft_xfa::data_path(self.tpl, som)).or_default().push(name.clone());
            }
            for names in by_path.values_mut() {
                names.sort();
            }
            self.by_path = Some(by_path);
            self.by_som = Some(by_som);
        }
        self.by_som.get_or_insert_with(Default::default)
    }

    /// The widgets bound to the data node at `path`, in name order.
    fn widgets_at(&mut self, path: &pdfcraft_xfa::DataPath) -> Vec<String> {
        self.by_som();
        self.by_path.as_ref().and_then(|m| m.get(path)).cloned().unwrap_or_default()
    }

    fn fields(&mut self) -> &mut HashMap<String, FieldInfo> {
        if self.fields.is_none() {
            self.fields = Some(field_infos(self.doc));
        }
        self.fields.get_or_insert_with(Default::default)
    }

    fn error(&mut self, e: String) {
        if self.run.out.errors.len() < MAX_ERRORS_PER_EVENT {
            self.run.out.errors.push(e);
        } else {
            self.dropped_output += 1;
        }
    }

    /// Keep console `lines`, up to [`MAX_CONSOLE_PER_EVENT`] for one event; the rest are counted.
    fn console(&mut self, lines: impl IntoIterator<Item = String>) {
        for l in lines {
            if self.run.out.console.len() < MAX_CONSOLE_PER_EVENT {
                self.run.out.console.push(l);
            } else {
                self.dropped_output += 1;
            }
        }
    }

    /// Show message `m`, up to [`MAX_ALERTS_PER_EVENT`] for one event; the rest are counted.
    fn alert(&mut self, m: crate::js::Message) {
        if self.run.out.alerts.len() < MAX_ALERTS_PER_EVENT {
            self.run.out.alerts.push(m);
        } else {
            self.dropped_output += 1;
        }
    }

    /// Change the data's structure (and the in-memory copy scripts read): the form is rebuilt
    /// for the next script.
    fn data_op(&mut self, op: pdfcraft_xfa::DataOp) {
        self.data.get_or_insert_with(Default::default).apply(&op);
        self.pending.push(op);
        self.invalidate();
    }

    /// Give the object at `som` the value `value`: in the data, and in every widget bound to
    /// that data node (each valued by its own kind: a check box by its on state, a list box by
    /// lines). Returns whether anything changed.
    fn set_value(&mut self, som: &str, value: &str) -> bool {
        use pdfcraft_forms::FieldKind as K;
        let path = pdfcraft_xfa::data_path(self.tpl, som);
        // A floating field shows the value of its data node in the text that embeds it (XFA 3.3
        // pp. 221–222): a page area's, or one another field shares, as well.
        // A bound non-interactive field draws its data as text, with no widget to update: a new
        // value there is drawn only by laying the form out again.
        let embedded = pdfcraft_xfa::path_is_embedded(self.tpl, &path) || pdfcraft_xfa::path_is_drawn(self.tpl, &path);
        let names = self.widgets_at(&path);
        // The data text: the widget at `som` says how its kind writes the value; without one,
        // the first widget bound to the node, else the value itself.
        let primary = self.by_som().get(som).cloned().or_else(|| names.first().cloned());
        let mut text = value.to_string();
        let mut changed = false;
        for name in &names {
            let Some(info) = self.fields().get(name).cloned() else { continue };
            let new_value: Vec<String> = match info.kind {
                K::CheckBox => {
                    if pdfcraft_xfa::data::is_on(value, &info.on_state) || value == info.on_state {
                        vec![info.on_state.clone()]
                    } else {
                        Vec::new()
                    }
                }
                K::Radio => {
                    let v = value.trim();
                    if v.is_empty() { Vec::new() } else { vec![v.to_string()] }
                }
                // Read-only fields still take values from scripts (calculated totals are
                // read-only); buttons and signatures hold none.
                K::PushButton | K::Signature => continue,
                K::List if info.multi => value.lines().map(str::trim).filter(|l| !l.is_empty()).map(str::to_string).collect(),
                _ => vec![value.to_string()],
            };
            let same = match info.kind {
                K::CheckBox => info.value.is_empty() == new_value.is_empty(),
                K::Radio => info.value.first() == new_value.first(),
                K::List if info.multi => info.value == new_value,
                _ => info.value.first().map_or(value.is_empty(), |v| v == value),
            };
            let updated = FieldInfo { value: new_value.clone(), ..info };
            if primary.as_deref() == Some(name.as_str()) {
                text = data_text(&updated);
            }
            if same {
                continue;
            }
            self.fields().insert(name.clone(), updated);
            self.field_changes.insert(name.clone(), new_value);
            changed = true;
        }
        if self.data.as_ref().and_then(|d| d.text_at(&path)).unwrap_or("") != text {
            self.value_op(som, path, text);
            changed = true;
        }
        if changed {
            self.changes.values += 1;
            self.embedded_changed |= embedded;
        }
        changed
    }

    /// Write what the scripts changed so far: the data as one rewrite, the field values, the
    /// overrides.
    fn flush(&mut self) -> Result<(), String> {
        let mut wrote = false;
        if !self.pending.is_empty() {
            let ops = std::mem::take(&mut self.pending);
            let r = pdfcraft_xfa::write_data_ops(self.doc, &ops, self.run.datasets).map_err(|e| e.to_string())?;
            if r.stream.is_some() {
                self.run.datasets = r.stream;
            }
            let mut candidates = std::mem::take(&mut self.pending_removals).into_iter();
            for path in r.removed {
                if let Some((_, som)) = candidates.find(|(candidate, _)| *candidate == path) {
                    self.run.instances_removed.push(som);
                }
            }
            self.console(r.warnings);
            wrote = true;
        }
        if !self.field_changes.is_empty() {
            let changes: Vec<pdfcraft_forms::FieldChange> = std::mem::take(&mut self.field_changes)
                .into_iter()
                .map(|(name, value)| pdfcraft_forms::FieldChange { name, value: Some(value), ..Default::default() })
                .collect();
            pdfcraft_forms::apply_script_changes(self.doc, &changes, &mut pdfcraft_forms::NoScripts).map_err(|e| e.to_string())?;
            self.fields = None;
        }
        if self.ov_dirty {
            pdfcraft_xfa::set_overrides(self.doc, &self.ov).map_err(|e| e.to_string())?;
            self.ov_dirty = false;
        }
        if wrote {
            // What the packet now holds (a value it could not take is reported above).
            self.data = pdfcraft_xfa::data_of(self.doc);
            self.invalidate();
        }
        Ok(())
    }

    /// Lay the form out again and give the new widgets their appearances.
    fn relayout(&mut self) -> Result<(), String> {
        if self.relayouts >= MAX_RELAYOUTS_PER_EVENT {
            if !self.relayouts_skipped {
                self.relayouts_skipped = true;
                self.error(format!(
                    "The form's scripts asked to lay it out again more than {MAX_RELAYOUTS_PER_EVENT} times; the form is laid out once more when they finish"
                ));
            }
            return Ok(());
        }
        self.relayouts += 1;
        self.restyle_pending = false;
        self.laid_out = true;
        self.flush()?;
        // Set before the layout: one that fails part way may already have replaced fields.
        self.run.relaid = true;
        self.embedded_changed = false;
        #[cfg(test)]
        counts::bump(&counts::LAYOUTS);
        let report = pdfcraft_xfa::rerender(self.doc, self.tpl).map_err(|e| e.to_string())?;
        if report.pages != self.run.page_count {
            // Later scripts read the new page count (`xfa.layout.pageCount()`) from a new session.
            self.run.page_count = report.pages;
            self.session = None;
        }
        self.console(report.warnings);
        crate::xfa_redraw(self.doc)?;
        self.console(crate::undrawn_field_warnings(self.doc));
        self.by_som = None;
        self.by_path = None;
        self.fields = None;
        self.invalidate();
        Ok(())
    }

    /// `xfa.host.resetData`: the fields back to their defaults, in the form and the data.
    fn reset(&mut self, names: &[String]) -> Result<(), String> {
        self.flush()?;
        let by_som = self.by_som().clone();
        let targets = (!names.is_empty()).then(|| ResetTargets::new(names));
        let wanted = |som: &str| targets.as_ref().is_none_or(|t| t.matches(som));
        let listed: Option<Vec<String>> = targets.as_ref().map(|_| by_som.iter().filter(|(som, _)| wanted(som)).map(|(_, f)| f.clone()).collect());
        // Fields and exclusion groups of the live form with no widget yet (a row an opening
        // script added, before the form is laid out again): their data goes back to the
        // template's default too, or the value would stay and be laid out and saved.
        let unshown: Vec<String> = {
            let live = self.live();
            let mut out = Vec::new();
            let mut stack: Vec<&pdfcraft_xfa::FormNode> = vec![&live.root];
            while let Some(n) = stack.pop() {
                if matches!(n.kind, Some(pdfcraft_xfa::NodeKind::Field | pdfcraft_xfa::NodeKind::ExclGroup))
                    && !by_som.contains_key(&n.som)
                    && wanted(&n.som)
                {
                    out.push(n.som.clone());
                }
                stack.extend(n.children.iter());
            }
            out
        };
        for som in unshown {
            // A floating field rich text embeds goes back to its default with every row that
            // holds it (below).
            if pdfcraft_xfa::field_is_embedded(self.tpl, &som) {
                continue;
            }
            let Some(text) = pdfcraft_xfa::reset_default(self.tpl, &som) else { continue };
            let path = pdfcraft_xfa::data_path(self.tpl, &som);
            self.reset_data(path, text);
        }
        // Names no widget answers to may still name a floating field (below).
        let widgets = !listed.as_ref().is_some_and(Vec::is_empty);
        if widgets {
            pdfcraft_forms::reset(self.doc, listed.as_deref()).map_err(|e| e.to_string())?;
        }
        self.fields = None;
        let infos = self.fields().clone();
        let listed: Option<HashSet<&String>> = listed.as_ref().map(|l| l.iter().collect());
        for (som, name) in by_som.iter().filter(|_| widgets) {
            if listed.as_ref().is_some_and(|l| !l.contains(name)) {
                continue;
            }
            let Some(info) = infos.get(name) else { continue };
            if matches!(info.kind, pdfcraft_forms::FieldKind::PushButton | pdfcraft_forms::FieldKind::Signature) {
                continue;
            }
            let path = pdfcraft_xfa::data_path(self.tpl, som);
            self.reset_data(path, data_text(info));
        }
        // A floating field without a widget (a hidden one, as forms place them) goes back to
        // its default too, and the text that embeds it shows that.
        for (som, default) in pdfcraft_xfa::embedded_fields(self.tpl) {
            if by_som.contains_key(&som) || !wanted(&som) {
                continue;
            }
            // Every row that holds it, not only the first.
            let names: Vec<String> = pdfcraft_xfa::data_path(self.tpl, &som).into_iter().map(|(name, _)| name).collect();
            let paths = self.data.as_ref().map(|d| d.paths_named(&names, pdfcraft_xfa::MAX_FORM_NODES)).unwrap_or_default();
            for path in paths {
                if self.data.as_ref().and_then(|d| d.text_at(&path)).unwrap_or("") != default {
                    self.embedded_changed = true;
                    self.data_op(pdfcraft_xfa::DataOp::Value { path, text: default.clone() });
                    self.changes.values += 1;
                }
            }
        }
        self.invalidate();
        Ok(())
    }

    /// Put a reset's `text` in the data at `path`, unless it already holds it: a multi-select
    /// list's picks (`value` elements) are compared as its lines (the write replaces them).
    fn reset_data(&mut self, path: pdfcraft_xfa::DataPath, text: String) {
        if self.data.as_ref().and_then(|d| d.value_at(&path)).unwrap_or_default() != text {
            self.embedded_changed |= pdfcraft_xfa::path_is_embedded(self.tpl, &path) || pdfcraft_xfa::path_is_drawn(self.tpl, &path);
            self.data_op(pdfcraft_xfa::DataOp::Value { path, text });
            self.changes.values += 1;
        }
    }

    /// A property of the object at `som` set by a script of `ev`: kept in the overrides (and so
    /// in the file, and in the undo step), the live form refreshed for the next script, and
    /// the form laid out again when the event ends. A value the property can't take (a colour
    /// that isn't one, a measurement that doesn't read) is refused with a console note, and the
    /// property keeps what it had, as it does on an object that keeps as many changes as one may;
    /// past the form's limit on changes, one message says so. The script that made a change the
    /// form doesn't keep reads its own value until it ends; the next script reads the form's.
    fn set_property(&mut self, ev: &ScriptEvent, som: &str, path: &str, attr: Option<&str>, value: &str, copied: bool) {
        // The form keeps a change only for an object its template makes once. Inside a subform
        // that may repeat, or on a page area, a path names another object once a row or a page
        // goes, and several objects may have one SOM path (unnamed fields of one container,
        // say): none is kept there, as the scripting host refuses it too.
        if !pdfcraft_xfa::som_made_once(self.tpl, som) {
            if !copied {
                let what = attr.map_or_else(|| path.to_string(), |a| format!("{path} {a}"));
                self.console([format!(
                    "{} ({}): {som}: {what} not set: the form keeps property changes only for objects its template makes once (not inside a \
                     subform that may repeat or a page area, and not at a SOM path several objects have)",
                    ev.som, ev.activity
                )]);
            }
            return;
        }
        let kept = if copied { self.ov.set_prop_copy(som, path, attr, value) } else { self.ov.set_prop(som, path, attr, value) };
        match kept {
            Ok(false) => {}
            // A value the host copied from a drawn edge is no change of the script's: not counted,
            // and one the form can't take (the template's own odd value) is left out quietly.
            Err(pdfcraft_xfa::PropRefused::Invalid(_)) if copied => {}
            Ok(true) => {
                self.ov_dirty = true;
                // Metadata, named values and screen-reader text are kept for scripts; the
                // pages don't show them, so they need no layout.
                self.restyle_pending |= pdfcraft_xfa::restyle::draws(path);
                if !copied {
                    self.changes.properties += 1;
                }
                // A validation script turned off changes the events, and a field's items,
                // pictures or value element change the value scripts read (a radio button's on
                // value): the tree is rebuilt for those.
                let structural = (path.starts_with("validate#") && attr == Some("scriptTest")) || pdfcraft_xfa::restyle::changes_live_value(path);
                // A later script in this event reads the change with the copy of the form it is
                // given, which needs no copying again.
                self.pend_prop(som, path, attr, value, copied);
                let refreshed = !structural
                    && match self.cached.as_mut() {
                        Some(live) => pdfcraft_xfa::refresh_props(&mut live.root, &self.ov, som),
                        None => true,
                    };
                if !refreshed {
                    self.invalidate();
                }
            }
            Err(pdfcraft_xfa::PropRefused::Invalid(why)) => {
                let what = attr.map_or_else(|| path.to_string(), |a| format!("{path} {a}"));
                self.console([format!("{} ({}): {som}: {what} not set: {why}", ev.som, ev.activity)]);
            }
            // One object has no room: named like a value it can't take, as other objects still
            // take changes (a copy the host made for the write is the write's, which says so).
            Err(pdfcraft_xfa::PropRefused::ObjectFull) => {
                if !copied {
                    let what = attr.map_or_else(|| path.to_string(), |a| format!("{path} {a}"));
                    self.console([format!(
                        "{} ({}): {som}: {what} not set: the object already keeps {} property changes",
                        ev.som,
                        ev.activity,
                        pdfcraft_xfa::restyle::MAX_PROP_CHANGES_PER_OBJECT
                    )]);
                }
            }
            Err(pdfcraft_xfa::PropRefused::Full) => {
                if !self.props_full {
                    self.props_full = true;
                    self.error(format!(
                        "The form's scripts changed more properties than a form keeps ({} changes, {} KiB of them); later changes are left out",
                        pdfcraft_xfa::restyle::MAX_PROP_OVERRIDES,
                        pdfcraft_xfa::restyle::MAX_PROP_OVERRIDE_BYTES / 1024
                    ));
                }
            }
        }
    }

    /// Apply what a script of `ev` did. Returns whether the form has to be laid out again.
    fn apply_effects(&mut self, ev: &ScriptEvent, effects: &[XfaEffect]) -> Result<bool, String> {
        let mut relayout = false;
        // One past the last number of each repeating subform's instances before the script ran,
        // as the effects leave it.
        let mut counts: HashMap<(String, String), usize> = HashMap::new();
        {
            // A copy of the shared reference: `live()` borrows `self` mutably.
            let tpl = self.tpl;
            let live = self.live();
            for e in effects {
                if let XfaEffect::AddInstance { som } | XfaEffect::RemoveInstance { som } = e
                    && let Some((_, parent_som, name, _)) = split_instance(tpl, som)
                {
                    let have = end_number(&live.root, &parent_som, &name);
                    counts.entry((parent_som, name)).or_insert(have);
                }
            }
        }
        // Resets in a row, applied together when the run of them ends.
        let mut pending_reset: Option<ResetRun> = None;
        for (at, e) in effects.iter().enumerate() {
            // Only a click script may print, save, open links or move the focus (not the
            // calculations a click sets off, nor anything run on open or on a change).
            if let Some(what) = click_only(e)
                && ev.activity != "click"
            {
                let note = format!("{} ({}): a script may only {what} when a button is clicked; ignored", ev.som, ev.activity);
                self.console([note]);
                continue;
            }
            match e {
                XfaEffect::SetValue { som, value } => {
                    if !self.numbered.contains(som) {
                        self.set_value(som, value);
                    }
                }
                XfaEffect::SetPresence { som, presence } => {
                    if self.ov.presence.insert(som.clone(), presence.clone()).as_ref() != Some(presence) {
                        self.ov_dirty = true;
                        self.changes.visibility += 1;
                        self.invalidate();
                        relayout = true;
                    }
                }
                XfaEffect::SetAccess { som, access } => {
                    if self.ov.access.insert(som.clone(), access.clone()).as_ref() != Some(access) {
                        self.ov_dirty = true;
                        self.changes.visibility += 1;
                        self.invalidate();
                        relayout = true;
                    }
                }
                XfaEffect::SetProperty { som, path, attr, value, copied } => self.set_property(ev, som, path, attr.as_deref(), value, *copied),
                XfaEffect::AddInstance { som } | XfaEffect::RemoveInstance { som } => {
                    let Some((parent, parent_som, name, index)) = split_instance(self.tpl, som) else { continue };
                    let key = (parent_som, name.clone());
                    let have = counts.get(&key).copied().unwrap_or(0);
                    if matches!(e, XfaEffect::AddInstance { .. }) {
                        counts.insert(key, have + 1);
                        self.data_op(pdfcraft_xfa::DataOp::Instances { parent, name, count: (index + 1).max(have + 1) });
                    } else {
                        // The data holds every shown instance before one is taken out.
                        counts.insert(key, have.saturating_sub(1));
                        self.data_op(pdfcraft_xfa::DataOp::Instances { parent: parent.clone(), name: name.clone(), count: have });
                        // SOM indexes after the removed instance shift down. A focus on
                        // the deleted instance itself must never reach its replacement.
                        if let Some((prefix, removed)) = indexed_som_tail(som) {
                            for (_, target) in &mut self.focus_requests {
                                shift_som_after_removal(target, prefix, removed);
                            }
                        }
                        let mut path = parent;
                        path.push((name, index));
                        self.pending_removals.push((path.clone(), som.clone()));
                        self.data_op(pdfcraft_xfa::DataOp::Remove(path));
                    }
                    self.changes.rows += 1;
                    relayout = true;
                }
                XfaEffect::MessageBox(m) => self.alert(m.clone()),
                XfaEffect::ResetData(names) => {
                    // A script resetting several subforms in a row (`resetData` once for each)
                    // resets them together: the same fields end up at their defaults.
                    // A script may ask for thousands of resets with other changes between them, each
                    // a scan of the form: past [`MAX_RESETS_PER_EVENT`] scans or the event's time
                    // budget a run is skipped ([`ResetBudget`]). Once the event is out of resets, a
                    // call's names are not prepared.
                    let run = pending_reset.get_or_insert_with(ResetRun::default);
                    if self.resets.spent(self.clock.spent()) {
                        run.skip();
                    } else {
                        run.add(names);
                    }
                    let next_is_reset = effects.get(at.saturating_add(1)).is_some_and(|e| matches!(e, XfaEffect::ResetData(_)));
                    if !next_is_reset && let Some(run) = pending_reset.take() {
                        // The deadline may have passed while the names were gathered or the pending
                        // changes were written (flushed first, as `reset` would): it is checked after.
                        self.flush()?;
                        if self.resets.admit(run.calls, self.clock.spent(), self.clock.budget_ms) {
                            self.reset(run.names())?;
                        }
                    }
                }
                XfaEffect::Print => self.run.out.requests.push(Request::Print),
                XfaEffect::SaveAs => self.run.out.requests.push(Request::SaveAs),
                XfaEffect::LaunchUrl(u) => self.run.out.requests.push(Request::LaunchUrl(u.clone())),
                XfaEffect::OpenAttachment { name, open } => self.run.out.requests.push(Request::OpenAttachment { name: name.clone(), open: *open }),
                XfaEffect::ShowPanel(p) => self.run.out.requests.push(Request::ShowPanel(*p)),
                XfaEffect::SetFocus(som) => {
                    self.focus_requests.push((self.run.out.requests.len(), Some(som.clone())));
                    self.run.out.requests.push(Request::Focus(String::new()));
                }
                XfaEffect::Beep => self.run.out.requests.push(Request::Beep),
                XfaEffect::Highlight(on) => {
                    self.run.highlight = *on;
                    // The session's scripts read the setting it started with: the next script
                    // gets a session that reads the new one.
                    self.session = None;
                    self.run.out.requests.push(Request::Highlight(*on));
                }
                XfaEffect::Recalculate => {}
                XfaEffect::Relayout => relayout = true,
            }
        }
        Ok(relayout)
    }

    /// Run one event script against the form as it is now. `None`: it was skipped because
    /// the event's budget is spent, or its target is absent or inactive.
    fn run(&mut self, ev: &ScriptEvent, new_text: &str) -> Result<Option<pdfcraft_js::xfa::XfaOutcome>, String> {
        if self.runs >= MAX_SCRIPTS_PER_EVENT || self.clock.spent() || self.run.ran_away {
            self.skipped += 1;
            return Ok(None);
        }
        // A preceding script can remove the object or make it or an ancestor inactive.
        // Check the current tree when firing each event, including queued calculations.
        if !has_active_node(&self.live().root, &ev.som, 0) {
            return Ok(None);
        }
        self.runs += 1;
        #[cfg(test)]
        self.check_live();
        let used = self.run.answers.used;
        let event = XfaEvent {
            activity: ev.activity.clone(),
            target: ev.som.clone(),
            new_text: new_text.to_string(),
            prev_text: String::new(),
            answers: self.run.answers.given.get(used..).unwrap_or_default().to_vec(),
        };
        let tpl = self.tpl;
        let root = match &self.js_root {
            Some(r) => Arc::clone(r),
            None => {
                self.pending_props.clear();
                self.pending_bytes = 0;
                #[cfg(test)]
                counts::bump(&counts::SNAPSHOTS);
                let mut r = to_js(&self.live().root, tpl);
                mark_changed(&mut r, &self.ov, 0);
                let r = Arc::new(r);
                self.js_root = Some(Arc::clone(&r));
                r
            }
        };
        let script = Script {
            source: ev.script.clone(),
            formcalc: ev.formcalc,
            event,
            root,
            limits: limits_for(&ev.activity),
            timeout: timeout_for(&ev.activity).saturating_mul(self.run.time_scale),
            props: self.pending_props.clone(),
        };
        let o = self.session().run(script);
        if o.abandoned {
            self.run.ran_away = true;
            // The thread is left to the runaway script: nothing more is sent to it.
            self.session = None;
        }
        self.clock.extend(o.waited);
        self.run.answers.used = used.saturating_add(o.messages);
        self.console(o.console.iter().cloned());
        for n in &o.notes {
            self.error(format!("{} ({}): {n}", ev.som, ev.activity));
        }
        // A script that fails keeps what it changed before the error, as JavaScript does: forms
        // often trip over an object an earlier version had, late in a script whose first lines
        // did the work (opening the next fields, showing a subform). An abandoned script, or
        // one the engine failed, reports no changes.
        if let Some(e) = &o.error {
            self.error(format!("{} ({}): {e}", ev.som, ev.activity));
        }
        if self.apply_effects(ev, &o.effects)? {
            if self.defer_relayout {
                self.relayout_owed = true;
            } else {
                self.relayout()?;
            }
        }
        Ok(Some(o))
    }

    /// Every calculate script, in document order: the field takes the script's result unless
    /// the script set a value itself.
    fn calculates(&mut self) -> Result<(), String> {
        let events: Vec<ScriptEvent> = self.live().events.iter().filter(|e| e.activity == "calculate").cloned().collect();
        for ev in &events {
            let Some(o) = self.run(ev, "")? else { continue };
            if o.error.is_some() || o.effects.iter().any(|e| matches!(e, XfaEffect::SetValue { som, .. } if *som == ev.som)) {
                continue;
            }
            if let Some(result) = o.result {
                self.set_value(&ev.som, &result);
            }
        }
        Ok(())
    }

    /// The SOM path of what a click on field `name` (at `som`) turned on or off, when it is a
    /// check box or a radio group: the check box itself, or the group's radio button now on.
    /// `None` for other fields, for a group left with no button on, and when the value is still
    /// `before` (set again, not clicked).
    fn clicked(&mut self, name: &str, som: &str, before: Option<&Vec<String>>) -> Option<String> {
        use pdfcraft_forms::FieldKind as K;
        let f = self.fields().get(name)?;
        if before.is_some_and(|b| *b == f.value) {
            return None;
        }
        match f.kind {
            K::CheckBox => Some(som.to_string()),
            K::Radio => {
                let on = f.value.first()?;
                f.buttons.iter().find(|(state, _)| state == on).map(|(_, button)| button.clone())
            }
            _ => None,
        }
    }

    /// The `activity` scripts of the object at `som` in the live form.
    fn events_of(&mut self, som: &str, activity: &str) -> Vec<ScriptEvent> {
        self.live().events.iter().filter(|e| e.som == som && e.activity == activity).cloned().collect()
    }

    /// Every script of `activity`, in document order (parents before their children).
    fn events_named(&mut self, activity: &str) -> Vec<ScriptEvent> {
        self.live().events.iter().filter(|e| e.activity == activity).cloned().collect()
    }

    /// Every layout:ready script, parents first. A field that numbers pages keeps the number the
    /// layout gave each page: the value a script writes to it is dropped (one value would put the
    /// same number on every page).
    fn layout_ready(&mut self) -> Result<(), String> {
        self.laid_out = false;
        let (ready, numbered) = {
            let live = self.live();
            let ready: Vec<ScriptEvent> = live.events.iter().filter(|e| e.activity == "layoutReady").cloned().collect();
            // The fields, gathered in one walk rather than one per script.
            let mut fields = HashSet::new();
            field_soms(&live.root, &mut fields, 0);
            let numbered: HashSet<String> = ready
                .iter()
                .filter(|e| fields.contains(&e.som) && pdfcraft_xfa::numbers_pages(&e.script, e.formcalc))
                .map(|e| e.som.clone())
                .collect();
            (ready, numbered)
        };
        self.numbered = numbered;
        for ev in &ready {
            self.run(ev, "")?;
        }
        self.numbered.clear();
        Ok(())
    }

    /// Lay the form out once more if a capped relayout is owed.
    fn owed_relayout(&mut self) -> Result<(), String> {
        if self.relayouts_skipped || self.relayout_owed || self.embedded_changed || self.restyle_pending {
            self.relayouts = 0;
            self.relayouts_skipped = false;
            self.relayout_owed = false;
            self.relayout()?;
        }
        Ok(())
    }

    /// End the event: lay the form out if a capped relayout is owed, run the layout:ready scripts
    /// again if the form was laid out again (once: what they lay out doesn't run them a third
    /// time), write what is left, and report what the limits cut.
    fn finish(mut self) -> Result<Changes, String> {
        #[cfg(test)]
        self.check_live();
        self.owed_relayout()?;
        if self.laid_out {
            self.layout_ready()?;
            self.owed_relayout()?;
        }
        self.flush()?;
        if !self.focus_requests.is_empty() {
            self.by_som();
            for (index, som) in self.focus_requests.into_iter().rev() {
                if let Some((name, object)) = som.as_ref().and_then(|som| self.by_som.as_ref()?.get(som).zip(self.objects_by_som.get(som))) {
                    self.run.out.requests[index] = Request::FocusField { name: name.clone(), object_id: crate::js::field_object_id(*object) };
                } else {
                    self.run.out.requests.remove(index);
                }
            }
        }
        self.session = None;
        if self.skipped > 0 {
            let why = if self.run.ran_away {
                "one ran too long".to_string()
            } else if self.runs >= MAX_SCRIPTS_PER_EVENT {
                format!("more than {MAX_SCRIPTS_PER_EVENT} scripts ran")
            } else {
                format!("the scripts took more than {} seconds", self.clock.budget_ms / 1000)
            };
            self.run.out.errors.push(format!("The form's scripts were stopped: {why}; {} more were skipped", self.skipped));
        }
        self.resets.report(&mut self.run.out.errors);
        if self.dropped_output > 0 {
            self.run.out.errors.push(format!("The form's scripts produced too much output; {} more messages were left out", self.dropped_output));
        }
        Ok(self.changes)
    }
}

impl Runner<'_, '_> {
    /// The live form kept up to date in place must be the form a fresh build gives: every
    /// field's SOM, value, presence and access (tests run this before every script and at the
    /// end of every event). A difference is a bug in the in-place refresh, so the test binary
    /// is ended at once: a panic here would be caught by the engine's guard and turned into a
    /// script error the test might not look at.
    #[cfg(test)]
    fn check_live(&mut self) {
        let Some(live) = self.cached.as_ref() else { return };
        let uses = pdfcraft_xfa::page_area_uses(self.doc, self.tpl);
        let fresh = pdfcraft_xfa::form_tree_paged(self.tpl, self.data.as_ref(), &self.ov, &uses);
        let (mut have, mut want) = (Vec::new(), Vec::new());
        collect_fields(&live.root, &mut have, 0);
        collect_fields(&fresh.root, &mut want, 0);
        if have != want {
            let differ: Vec<String> =
                have.iter().zip(want.iter()).filter(|(a, b)| a != b).take(5).map(|(a, b)| format!("live {a:?} vs fresh {b:?}")).collect();
            eprintln!("the live form diverged from a fresh build ({} vs {} fields): {}", have.len(), want.len(), differ.join("; "));
            std::process::abort();
        }
    }
}

/// Every field's (SOM, value, presence, access), in document order.
#[cfg(test)]
fn collect_fields(n: &FormNode, out: &mut Vec<(String, String, String, String)>, depth: usize) {
    if depth > 64 {
        return;
    }
    if n.kind == Some(NodeKind::Field) {
        out.push((n.som.clone(), n.value.clone(), n.presence.clone(), n.access.clone()));
    }
    for c in &n.children {
        collect_fields(c, out, depth + 1);
    }
}

/// Reflow a laid-out XFA form when an edited multiline field can grow, or an edited text field,
/// choice list, check box or radio group is embedded in rich text (a floating field, whose value
/// that text shows) or shares its data with a field drawn as text. The datasets must
/// already hold the final values, including calculation results. Fixed-height fields keep
/// their existing geometry; forms without scripts parse their template only when needed.
/// `Some` means pages/widgets were rebuilt and the caller must fully refresh its snapshot.
pub(crate) fn relayout_changed_text(
    doc: &mut pdfcraft_cos::Document,
    cached: Option<&Template>,
    before: &[pdfcraft_forms::Field],
) -> Result<Option<Vec<String>>, String> {
    if pdfcraft_xfa::existing_layout(doc).is_none() {
        return Ok(None);
    }
    let current = &*doc;
    let mut changed = before
        .iter()
        .filter(|f| {
            use pdfcraft_forms::FieldKind as K;
            matches!(f.kind, K::Text | K::Combo | K::List | K::CheckBox | K::Radio)
        })
        .filter_map(|f| {
            let object = current.get(f.obj);
            let dict = object.as_dict()?;
            if value_unchanged(current, f, dict.get(b"V")) {
                return None;
            }
            dict.get(pdfcraft_xfa::SOM_KEY).and_then(|s| current.resolve(s).as_string().map(|s| s.to_text()))
        })
        .peekable();
    if changed.peek().is_none() {
        return Ok(None);
    }
    let template = match cached {
        Some(tpl) => std::borrow::Cow::Borrowed(tpl),
        None => std::borrow::Cow::Owned(pdfcraft_xfa::template_of(current).map_err(|e| e.to_string())?),
    };
    let reflow = changed.any(|som| {
        pdfcraft_xfa::field_grows_with_text(&template, &som)
            || pdfcraft_xfa::field_is_embedded(&template, &som)
            || pdfcraft_xfa::path_is_drawn(&template, &pdfcraft_xfa::data_path(&template, &som))
    });
    drop(changed);
    if !reflow {
        return Ok(None);
    }
    let report = pdfcraft_xfa::rerender(doc, &template).map_err(|e| e.to_string())?;
    crate::xfa_redraw(doc)?;
    Ok(Some(report.warnings))
}

/// Whether field `f` still holds the value it had (`f.value`), its `/V` being `v`: a list box's
/// picks are an array, a check box's state a name (Off for none, as the field's value has
/// none), and of a text field only the first value counts. Compared in place, so an edit costs
/// no copy of every field's value.
fn value_unchanged(doc: &pdfcraft_cos::Document, f: &pdfcraft_forms::Field, v: Option<&pdfcraft_cos::Object>) -> bool {
    use pdfcraft_cos::Object as O;
    let text = f.kind == pdfcraft_forms::FieldKind::Text;
    let first = f.value.first().map_or("", String::as_str);
    // The value is the one string `is` accepts.
    let one = |is: &dyn Fn(&str) -> bool| if text { is(first) } else { matches!(f.value.as_slice(), [old] if is(old)) };
    let none = if text { first.is_empty() } else { f.value.is_empty() };
    let held;
    let v = match v {
        Some(r @ O::Ref(_)) => {
            held = doc.resolve(r);
            Some(&*held)
        }
        v => v,
    };
    match v {
        Some(O::Array(items)) => {
            let mut old = f.value.iter();
            for item in items {
                let held_item;
                let item = match item {
                    O::Ref(_) => {
                        held_item = doc.resolve(item);
                        &*held_item
                    }
                    i => i,
                };
                let Some(s) = item.as_string() else { continue };
                if text {
                    return s.text_eq(first);
                }
                if !old.next().is_some_and(|o| s.text_eq(o)) {
                    return false;
                }
            }
            if text { none } else { old.next().is_none() }
        }
        Some(O::Name(n)) if n.as_slice() == b"Off" => none,
        Some(O::Name(n)) => {
            let n = String::from_utf8_lossy(n);
            one(&|old| old == n)
        }
        Some(v) => match v.as_string() {
            Some(s) => one(&|old| s.text_eq(old)),
            None => none,
        },
        None => none,
    }
}

/// Work an event does, counted for tests: the live form built, the copies of it made for the
/// scripts, the layouts. Timing-independent, so tests can say the work doesn't grow with the
/// number of writes.
#[cfg(test)]
pub(crate) mod counts {
    use std::cell::Cell;
    thread_local! {
        pub(crate) static TREES: Cell<usize> = const { Cell::new(0) };
        pub(crate) static SNAPSHOTS: Cell<usize> = const { Cell::new(0) };
        pub(crate) static LAYOUTS: Cell<usize> = const { Cell::new(0) };
    }
    pub(crate) fn bump(c: &'static std::thread::LocalKey<Cell<usize>>) {
        c.with(|c| c.set(c.get().saturating_add(1)));
    }
    /// (trees, snapshots, layouts) since the last call, and start again.
    pub(crate) fn take() -> (usize, usize, usize) {
        (TREES.with(|c| c.replace(0)), SNAPSHOTS.with(|c| c.replace(0)), LAYOUTS.with(|c| c.replace(0)))
    }
}

/// Most property changes handed to a script with the copy of the form it is given; past them
/// the copy is made again. A script's start copies the form once and goes through these once,
/// so this keeps a start's work within a copy's.
const MAX_PENDING_PROPS: usize = 4_096;

/// Most bytes those changes hold (path, property and value): every script's start copies them,
/// and one value may be thousands of characters (a message, a tool tip), so their number alone
/// does not bound a start's work. The changes forms make are short (a colour, a presence: some
/// 100 bytes with the path), so [`MAX_PENDING_PROPS`] of them stay under half of this; past it
/// the copy of the form is made again, which is what the script would cost without this list.
const MAX_PENDING_PROP_BYTES: usize = 1 << 20;

/// On open, in the order another viewer runs them: initialize scripts (children before their
/// parent), form:ready (parents first), layout:ready (parents first; the form is laid out by
/// now), docReady, then the calculations. Returns what they changed.
///
/// layout:ready runs here, where forms set themselves up (turning field highlighting on, say),
/// and again whenever a later script lays the form out again ([`Runner::finish`]).
pub(crate) fn on_open(doc: &mut pdfcraft_cos::Document, tpl: &Template, run: &mut XfaRun) -> Result<Changes, String> {
    let mut r = Runner::new(doc, tpl, run, OPEN_BUDGET_MS);
    // The scripts read the live form (template, data and overrides), not the pages, so the
    // pages are laid out once, after the last of the initialize scripts. Laying a large form out
    // after every script that hides a subform spent the time limit on the first few, and the
    // form was kept half initialized: a page its initialize scripts hide stayed open to typing
    // until the next opening hid it and reset its data.
    r.defer_relayout = true;
    let initialize = children_first(r.events_named("initialize"));
    for ev in &initialize {
        r.run(ev, "")?;
    }
    // The calculations, before form:ready (XFA 3.3 fires the form ready event once they have run;
    // another viewer runs them there too).
    r.calculates()?;
    let calculated = r.field_changes.clone();
    // `ready` without `ref="$layout"` is form:ready: in the reverse of initialize's order, the
    // root first and the objects inside it last to first, as another viewer runs it.
    for ev in &objects_reversed(children_first(r.events_named("ready"))) {
        r.run(ev, "")?;
    }
    // Lay the form out once for what the scripts so far changed, then the layout:ready scripts
    // see the new pages.
    r.defer_relayout = false;
    r.owed_relayout()?;
    r.layout_ready()?;
    for ev in &r.events_named("docReady") {
        r.run(ev, "")?;
    }
    // A ready script wrote a value: the calculations run again, as after any change (which of
    // them read it isn't known here, so all of them).
    if r.field_changes != calculated {
        r.calculates()?;
    }
    r.finish()
}

/// What a click on a check box or radio button runs once it has set the value, in order: the
/// change scripts, then the click scripts, each reading the new value. A radio group runs each
/// activity's scripts, then the radio button now on runs its own; the button it turned off runs
/// none. Exit scripts follow, as after any change: the button's, then the group's. This is the
/// order another viewer showed on a synthetic form.
const TOGGLE_ORDER: [&str; 2] = ["change", "click"];

/// `events` with their objects in the reverse order, each object's own events keeping theirs.
fn objects_reversed(events: Vec<ScriptEvent>) -> Vec<ScriptEvent> {
    let mut objects: Vec<Vec<ScriptEvent>> = Vec::new();
    for ev in events {
        match objects.last_mut() {
            Some(last) if last.first().is_some_and(|e| e.som == ev.som) => last.push(ev),
            _ => objects.push(vec![ev]),
        }
    }
    objects.into_iter().rev().flatten().collect()
}

/// `events` (in document order) reordered so that each object's come after those of the objects
/// inside it, siblings keeping their order; an object's own events keep theirs.
fn children_first(events: Vec<ScriptEvent>) -> Vec<ScriptEvent> {
    let mut out = Vec::with_capacity(events.len());
    // The objects whose events wait for their children's, outermost first.
    let mut open: Vec<Vec<ScriptEvent>> = Vec::new();
    for ev in events {
        while let Some(top) = open.last() {
            let parent = top.first().map_or("", |e| e.som.as_str());
            // The same object, or one inside it (the root may have an empty path).
            let inside = parent.is_empty() || ev.som == parent || ev.som.strip_prefix(parent).is_some_and(|rest| rest.starts_with('.'));
            if inside {
                break;
            }
            out.extend(open.pop().unwrap_or_default());
        }
        match open.last_mut() {
            Some(top) if top.first().is_some_and(|e| e.som == ev.som) => top.push(ev),
            _ => open.push(vec![ev]),
        }
    }
    while let Some(top) = open.pop() {
        out.extend(top);
    }
    out
}

/// After fields `names` took new values: each one's change, exit and validate scripts, then
/// the calculations once (or only those, after a reset). A check box or radio button runs its
/// click scripts too ([`TOGGLE_ORDER`]): it changes only when it is clicked, and a click script
/// reads the new value. A validate script that answers false, or fails, shows its message as
/// the field's scripts left it ([`pdfcraft_xfa::field_now`]); the value stays, as Acrobat marks
/// the field invalid rather than reverting it. `before` holds each field's value before the
/// edit: a check box or radio group set to the value it had runs no click scripts, since
/// nothing was clicked. A field named twice (a batch that sets it twice) is compared the second
/// time with what the first left, so it is clicked once at most. The SOM paths whose exit
/// scripts ran go into `exited`.
pub(crate) fn on_changes(
    doc: &mut pdfcraft_cos::Document,
    tpl: &Template,
    names: &[String],
    before: &HashMap<String, Vec<String>>,
    run: &mut XfaRun,
    exited: &mut Vec<String>,
) -> Result<(), String> {
    let mut r = Runner::new(doc, tpl, run, OPEN_BUDGET_MS);
    // Each field's value once its scripts have run, for a later mention of the same field.
    let mut done: HashMap<String, Vec<String>> = HashMap::new();
    for name in names {
        let som = r.by_som().iter().find(|(_, f)| *f == name).map(|(s, _)| s.clone());
        let Some(som) = som else { continue };
        let value = r.fields().get(name).map(|f| f.value.join("\n")).unwrap_or_default();
        let clicked = r.clicked(name, &som, done.get(name).or_else(|| before.get(name)));
        let steps: &[&str] = if clicked.is_some() { &TOGGLE_ORDER } else { &["change"] };
        // A radio group's button now on runs each activity's scripts after the group's, and
        // its exit scripts before the group's, as when leaving it.
        let button = clicked.as_deref().filter(|b| *b != som);
        for activity in steps.iter().copied() {
            for at in [Some(som.as_str()), button].into_iter().flatten() {
                for ev in r.events_of(at, activity) {
                    r.run(&ev, &value)?;
                }
            }
        }
        if let Some(b) = button {
            let mut ran_exit = false;
            for ev in r.events_of(b, "exit") {
                ran_exit |= r.run(&ev, &value)?.is_some();
            }
            if ran_exit {
                exited.push(b.to_string());
            }
        }
        // Noted only when an exit script ran, whether it succeeded or failed: it has run for this
        // focus loss, and a failed script keeps what it changed before its error, so running it
        // again would repeat that and the error. One the event's budget skipped, or one never
        // reached because an earlier script stopped the run, is still to run when the field
        // loses focus.
        let mut ran_exit = false;
        for ev in r.events_of(&som, "exit") {
            ran_exit |= r.run(&ev, &value)?.is_some();
        }
        if ran_exit {
            exited.push(som.clone());
        }
        // The script test when the user leaves the field (XFA 3.3 p. 396); the value stays as
        // typed.
        let value = r.fields().get(name).map(|f| f.value.join("\n")).unwrap_or_default();
        for ev in r.events_of(&som, "validate") {
            let Some(o) = r.run(&ev, &value)? else { continue };
            if (o.result_bool == Some(false) || o.error.is_some()) && !value.trim().is_empty() {
                // The script test's message as the scripts left it, read after the test ran: the
                // field's change and exit scripts may have set it, and so may the test itself
                // before it failed. The live form's events carry the message it was built with,
                // which a message change alone doesn't rebuild.
                let field = pdfcraft_xfa::field_now(r.tpl, &r.ov, &som);
                let message = match &field {
                    Some(f) => f.validate_message.clone(),
                    None => ev.message.clone(),
                };
                r.alert(crate::js::Message::plain(message.unwrap_or_else(|| format!("{name}: the value is not valid"))));
            }
        }
        if let Some(f) = r.fields().get(name) {
            done.insert(name.clone(), f.value.clone());
        }
    }
    r.calculates()?;
    r.finish().map(|_| ())
}

/// The form was laid out again outside its scripts (a field's text grew or shrank): its
/// layout:ready scripts run, as after any new layout, and what they change is written.
pub(crate) fn on_layout(doc: &mut pdfcraft_cos::Document, tpl: &Template, run: &mut XfaRun) -> Result<(), String> {
    let mut r = Runner::new(doc, tpl, run, OPEN_BUDGET_MS);
    r.layout_ready()?;
    r.finish().map(|_| ())
}

/// The form's data changed outside its scripts (a data file imported, a picture chosen): lay
/// the form out again from the data, then, when `calculate`, run every calculation.
pub(crate) fn on_data_replaced(doc: &mut pdfcraft_cos::Document, tpl: &Template, calculate: bool, run: &mut XfaRun) -> Result<(), String> {
    let mut r = Runner::new(doc, tpl, run, OPEN_BUDGET_MS);
    r.relayout()?;
    if calculate {
        r.calculates()?;
    }
    r.finish().map(|_| ())
}

/// A text value typed into the laid-out XFA date field `name` by another of its edit picture's
/// patterns, written in the first ([`pdfcraft_xfa::typed_date`]); `None` for anything else.
/// `tpl` is the template the scripts use, when they run; otherwise it is read from `doc`.
pub(crate) fn typed_date(
    doc: &pdfcraft_cos::Document,
    tpl: Option<&Template>,
    name: &str,
    value: &pdfcraft_forms::FieldValue,
) -> Option<pdfcraft_forms::FieldValue> {
    let pdfcraft_forms::FieldValue::Text(text) = value else { return None };
    let som = pdfcraft_xfa::fields_by_som(doc).into_iter().find_map(|(som, n)| (n == name).then_some(som))?;
    let read;
    let tpl = match tpl {
        Some(t) => t,
        None => {
            read = pdfcraft_xfa::template_of(doc).ok()?;
            &read
        }
    };
    pdfcraft_xfa::typed_date(tpl, &som, text).map(pdfcraft_forms::FieldValue::Text)
}

/// A button's click script (or any event, by SOM path and activity), then calculations.
pub(crate) fn on_event(doc: &mut pdfcraft_cos::Document, tpl: &Template, som: &str, activity: &str, run: &mut XfaRun) -> Result<(), String> {
    let mut r = Runner::new(doc, tpl, run, EVENT_BUDGET_MS);
    let events = r.events_of(som, activity);
    if events.is_empty() {
        return Err(format!("{som} has no {activity} script"));
    }
    for ev in events {
        r.run(&ev, "")?;
    }
    // The calculations that follow get a budget of their own.
    r.clock = Clock::start(OPEN_BUDGET_MS.saturating_mul(u64::from(r.run.time_scale)));
    r.calculates()?;
    r.finish().map(|_| ())
}

/// A field gaining (`enter`) or losing (`exit`) focus: its scripts for that activity, then, when
/// they changed something, the calculations. Returns what changed; nothing (and no error) when
/// the field has no such script, so a focus change with nothing to run leaves the form alone.
pub(crate) fn on_focus(doc: &mut pdfcraft_cos::Document, tpl: &Template, som: &str, activity: &str, run: &mut XfaRun) -> Result<Changes, String> {
    let mut r = Runner::new(doc, tpl, run, EVENT_BUDGET_MS);
    let events = r.events_of(som, activity);
    if events.is_empty() {
        return Ok(Changes::default());
    }
    // The field's value, as the script's event sees it (`xfa.event.prevText`, `newText`).
    let value = r.by_som().get(som).cloned().and_then(|name| r.fields().get(&name).map(|f| f.value.join("\n"))).unwrap_or_default();
    for ev in events {
        r.run(&ev, &value)?;
    }
    if !r.changes.is_empty() {
        // The calculations that follow get a budget of their own.
        r.clock = Clock::start(OPEN_BUDGET_MS.saturating_mul(u64::from(r.run.time_scale)));
        r.calculates()?;
    }
    r.finish()
}

/// The SOM path of widget `widget` of field `field`: each radio button of a group has its own,
/// and a field's copies on several pages share one. `None` when the field has no widget
/// `widget`: the field's own path is only for a widget that records none, so a widget index
/// out of range never reaches the field (for a radio field, the group).
pub(crate) fn widget_som(doc: &pdfcraft_cos::Document, field: &pdfcraft_forms::Field, widget: usize) -> Option<String> {
    let som_of = |obj: pdfcraft_cos::ObjRef| {
        let object = doc.get(obj);
        object.as_dict()?.get(pdfcraft_xfa::SOM_KEY).map(|s| doc.resolve(s))?.as_string().map(|s| s.to_text())
    };
    let w = field.widgets.get(widget)?;
    som_of(w.obj).or_else(|| som_of(field.obj))
}

/// Does the live form give SOM path `som` an `activity` script?
pub(crate) fn has_event(doc: &pdfcraft_cos::Document, tpl: &Template, som: &str, activity: &str) -> bool {
    // Page-master copies have a SOM path of their own on each page (`master[1]…`).
    let uses = pdfcraft_xfa::page_area_uses(doc, tpl);
    let live = pdfcraft_xfa::form_tree_paged(tpl, pdfcraft_xfa::data_of(doc).as_ref(), &pdfcraft_xfa::overrides_of(doc, tpl), &uses);
    has_active_node(&live.root, som, 0) && live.events.iter().any(|e| e.som == som && e.activity == activity)
}

/// The SOM path of a generated field whose template has a click script.
pub(crate) fn clickable_som(doc: &pdfcraft_cos::Document, tpl: &Template, field: &pdfcraft_forms::Field) -> Option<String> {
    scripted_som(doc, tpl, field, "click")
}

/// The SOM path of a generated field whose template has an `activity` script.
pub(crate) fn scripted_som(doc: &pdfcraft_cos::Document, tpl: &Template, field: &pdfcraft_forms::Field, activity: &str) -> Option<String> {
    // The field's own SOM path: each page-master copy has one of its own (`master[1]…`).
    let object = doc.get(field.obj);
    let som = object.as_dict()?.get(pdfcraft_xfa::SOM_KEY).map(|s| doc.resolve(s))?.as_string()?.to_text();
    let uses = pdfcraft_xfa::page_area_uses(doc, tpl);
    let live = pdfcraft_xfa::form_tree_paged(tpl, pdfcraft_xfa::data_of(doc).as_ref(), &pdfcraft_xfa::overrides_of(doc, tpl), &uses);
    live.events.iter().any(|e| e.som == som && e.activity == activity).then_some(som)
}

/// The parsed template of a laid-out XFA form, kept for the document's life, when it has
/// scripts to run (`None` otherwise: nothing about the form is scripted).
pub(crate) fn template(doc: &pdfcraft_cos::Document) -> Option<Arc<Template>> {
    pdfcraft_xfa::template_of(doc).ok().filter(pdfcraft_xfa::has_scripts).map(Arc::new)
}

/// Push buttons PdfCraft generated for XFA click scripts carry no PDF action (the script is
/// XFA's, not Acrobat JavaScript): give them one that runs the script by the field's SOM path.
pub(crate) fn mark_script_buttons(doc: &pdfcraft_cos::Document, fields: &mut [pdfcraft_forms::Field]) {
    for f in fields.iter_mut() {
        if f.kind == pdfcraft_forms::FieldKind::PushButton
            && f.button.is_none()
            && std::iter::once(f.obj)
                .chain(f.widgets.iter().map(|w| w.obj))
                .any(|r| doc.get(r).as_dict().is_some_and(|d| d.contains(pdfcraft_xfa::CLICK_KEY)))
        {
            f.button = Some(pdfcraft_forms::af::ButtonAction::Script(String::new()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A run of resets keeps each name once, in the order first given, and a reset of the whole
    /// form takes in the rest, before or after it.
    #[test]
    fn resets_in_a_row_keep_each_name_once_and_a_whole_form_reset_wins() {
        let v = |xs: &[&str]| xs.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let mut run = ResetRun::default();
        run.add(&v(&["a", "b", "a"]));
        run.add(&v(&["c", "b"]));
        assert_eq!(run.names(), v(&["a", "b", "c"]).as_slice());
        run.add(&[]);
        assert!(run.names().is_empty());
        run.add(&v(&["d"]));
        assert!(run.names().is_empty(), "still the whole form");
        let mut first = ResetRun::default();
        first.add(&[]);
        first.add(&v(&["a"]));
        assert!(first.names().is_empty());
    }

    /// An event's resets are bounded by scans of the form, not by calls: past
    /// [`MAX_RESETS_PER_EVENT`] runs, or once the time budget is spent, a run is refused, and
    /// the event reports each refused call under its cause.
    #[test]
    fn reset_runs_past_the_count_or_the_time_budget_are_skipped_and_reported() {
        let mut b = ResetBudget::default();
        assert!(b.admit(1_500, false, 5_000), "a long run of calls is one scan");
        for _ in 1..MAX_RESETS_PER_EVENT {
            assert!(b.admit(1, false, 5_000));
        }
        assert!(b.spent(false));
        assert!(!b.admit(3, false, 5_000), "one scan more than the count");
        let mut errors = Vec::new();
        b.report(&mut errors);
        assert!(
            errors.len() == 1 && errors[0].contains(&format!("more than {MAX_RESETS_PER_EVENT} resets")) && errors[0].contains("3 more"),
            "{errors:?}"
        );

        let mut late = ResetBudget::default();
        assert!(late.spent(true));
        assert!(!late.admit(2, true, 5_000), "a run past the deadline");
        let mut errors = Vec::new();
        late.report(&mut errors);
        assert!(errors.len() == 1 && errors[0].contains("more than 5 seconds") && errors[0].contains("2 more"), "{errors:?}");
    }

    /// Adding a name to a run costs the same however many it holds: two runs of 60,000
    /// distinct names merge at once (comparing each name with every kept one is 3.6 billion
    /// comparisons).
    #[test]
    fn a_long_run_of_reset_names_merges_in_linear_time() {
        let a: Vec<String> = (0..60_000).map(|i| format!("form1[0].a{i}")).collect();
        let b: Vec<String> = (0..60_000).map(|i| format!("form1[0].b{i}")).collect();
        let started = std::time::Instant::now();
        let mut run = ResetRun::default();
        run.add(&a);
        run.add(&b);
        assert_eq!(run.names().len(), 120_000);
        assert!(started.elapsed() < std::time::Duration::from_secs(2), "took {:?}", started.elapsed());
    }

    /// Matching objects against a reset's names costs the same however many names there are:
    /// 5,000 objects against 50,000 names that miss them all is 250 million comparisons when
    /// each object is compared with every name.
    #[test]
    fn matching_many_objects_against_many_reset_names_is_bounded() {
        let names: Vec<String> = (0..50_000).map(|i| format!("form1.page1.other{i}")).collect();
        let started = std::time::Instant::now();
        let targets = ResetTargets::new(&names);
        let hits = (0..5_000).filter(|i| targets.matches(&format!("form1[0].page1[0].table[0].row[{i}].item[0]"))).count();
        assert_eq!(hits, 0);
        assert!(targets.matches("form1[0].page1[0].other49999[0]"));
        assert!(started.elapsed() < std::time::Duration::from_secs(2), "took {:?}", started.elapsed());
    }

    /// A pending focus follows the removed instance by its SOM index. A subform that shares its
    /// name with an area before it is numbered after the area, and is the instance its path
    /// names: the area alone is no data scope, so the subform keeps its segment and number.
    #[test]
    fn focus_shift_uses_the_som_index_of_a_subform_named_as_an_area() {
        let (tpl, _) = pdfcraft_xfa::parse(
            r#"<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/">
                <subform name="form"><area name="row"/><subform name="row"><occur min="1" max="4"/></subform></subform>
            </template>"#,
        )
        .unwrap();
        let removed = "form[0].row[1]";
        let (_, parent, name, index) = split_instance(&tpl, removed).unwrap();
        assert_eq!((parent.as_str(), name.as_str(), index), ("form[0]", "row", 1));
        let (prefix, index) = indexed_som_tail(removed).unwrap();
        for (before, after) in [
            ("form[0].row[0].amount[0]", Some("form[0].row[0].amount[0]")),
            ("form[0].row[1].amount[0]", None),
            ("form[0].row[2].amount[0]", Some("form[0].row[1].amount[0]")),
        ] {
            let mut target = Some(before.to_owned());
            shift_som_after_removal(&mut target, prefix, index);
            assert_eq!(target.as_deref(), after);
        }
        assert!(indexed_som_tail("form[0].row[bad]").is_none());
    }

    #[test]
    fn script_names_match_indexed_som_paths() {
        let som_matches = |som: &str, name: &str| ResetTargets::new(&[name.to_string()]).matches(som);
        assert!(som_matches("form[0].page1[0].qty[0]", "qty"));
        assert!(som_matches("form[0].page1[0].qty[0]", "page1.qty"));
        assert!(som_matches("form[0].page1[0].qty[0]", "xfa.form.form.page1.qty"));
        assert!(som_matches("form[0].page1[0].qty[0]", "$form.form.page1.qty"));
        assert!(som_matches("form[0].page1[0].table[0].row[2].amount[0]", "table"));
        assert!(som_matches("form[0].page1[0].table[0].row[2].amount[0]", "table.row[0].amount"));
        assert!(!som_matches("form[0].page1[0].qty[0]", "qt"));
        assert!(!som_matches("form[0].page1[0].price[0]", "qty"));
        assert!(!som_matches("form[0].page1[0].qty[0]", "page1.page1.qty"));
        assert!(!som_matches("form[0].page1[0].qty[0]", " . "));
        assert!(!ResetTargets::new(&[]).matches("form[0].qty[0]"));
        let many = ResetTargets::new(&["price".into(), "page1.qty".into()]);
        assert!(many.matches("form[0].page1[0].qty[0]") && many.matches("form[0].page2[0].price[0]"));
        assert_eq!(
            split_instance(&Template::default(), "form[0].table[0].row[2]").map(|(p, ps, n, i)| (p.len(), ps, n, i)),
            Some((2, "form[0].table[0]".into(), "row".into(), 2))
        );
    }

    /// The scripts' snapshot shares the template's property trees: the next script's, and the
    /// next event's (a live form built again, from a copy of the template as overrides make
    /// one), point at the trees the first converted rather than converting them again.
    #[test]
    fn snapshots_share_property_trees_across_runs_and_events() {
        let fields: String = (0..2_000)
            .map(|i| format!(r#"<field name="f{i}"><ui><choiceList/></ui><border><edge/><fill><color value="1,2,3"/></fill></border></field>"#))
            .collect();
        let xml = format!(
            r#"<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/"><subform name="form" layout="tb">{fields}</subform></template>"#
        );
        let (tpl, _) = pdfcraft_xfa::parse(&xml).unwrap();
        let live = pdfcraft_xfa::form_tree(&tpl, None, &Default::default());
        let a = to_js(&live.root, &tpl);
        let b = to_js(&live.root, &tpl);
        // A tree built again (with a script's overrides) is still the form's: same copies.
        let copy = pdfcraft_xfa::apply_overrides(&tpl, &Default::default());
        let c = to_js(&pdfcraft_xfa::form_tree(&copy, None, &Default::default()).root, &tpl);
        assert_eq!(a.children.len(), 2_000);
        for ((x, y), z) in a.children.iter().zip(&b.children).zip(&c.children) {
            assert!(Arc::ptr_eq(&x.props, &y.props) && Arc::ptr_eq(&x.props, &z.props));
        }
        assert_eq!(a.children[0].props.elements[1].children[1].children[0].attrs, [("value".to_string(), "1,2,3".to_string())]);
    }

    /// A form's copies of its property trees are its own: kept for its later snapshots, and
    /// dropped with its template when the form is closed, whatever other forms do.
    #[test]
    fn a_closed_forms_property_copies_go_with_its_template() {
        let xml = |name: &str| {
            format!(
                r#"<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/"><subform name="form" layout="tb"><field name="{name}"><border><edge/></border></field></subform></template>"#
            )
        };
        let (closed, _) = pdfcraft_xfa::parse(&xml("a")).unwrap();
        let (open, _) = pdfcraft_xfa::parse(&xml("b")).unwrap();
        let live = pdfcraft_xfa::form_tree(&closed, None, &Default::default());
        let snapshot = to_js(&live.root, &closed);
        let copy = Arc::downgrade(&snapshot.children[0].props);
        drop(snapshot);
        assert!(copy.upgrade().is_some(), "kept for the form's next snapshot");
        // Another form's snapshot neither keeps nor needs this form's copies.
        let other = to_js(&pdfcraft_xfa::form_tree(&open, None, &Default::default()).root, &open);
        assert!(!Arc::ptr_eq(&other.children[0].props, &copy.upgrade().unwrap_or_default()));
        drop(live);
        drop(closed);
        assert!(copy.upgrade().is_none(), "closing the form drops its copies at once");
    }

    /// A live form node whose property tree is told apart by an attribute; the template's own
    /// (no changes kept for it), as `form_tree` gives such a node.
    fn marked(mark: &str) -> FormNode {
        let props = Arc::new(Props { attrs: vec![("mark".into(), mark.into())], elements: Vec::new(), ..Default::default() });
        FormNode { template_props: Arc::clone(&props), props, ..Default::default() }
    }

    /// The copy made of a tree is the one every later snapshot of the form gets, and the map
    /// holds one entry for it.
    #[test]
    fn later_snapshots_of_a_form_get_the_same_copy() {
        let tpl = Template::default();
        let node = marked("a");
        let first = to_js(&node, &tpl);
        let second = to_js(&node, &tpl);
        assert!(Arc::ptr_eq(&first.props, &second.props));
        let copies = props_copies(&tpl).expect("the engine's map");
        assert_eq!(copies.len(), 1);
        assert!(copy_of(&copies, &node.props).is_some_and(|c| Arc::ptr_eq(&c, &first.props)));
    }

    /// The map is keyed by a tree's address, so a tree freed and another made at the same
    /// address must never get the first one's copy (the ABA case). An entry's weak reference
    /// keeps the freed tree's allocation, so its address is not reused while the entry exists;
    /// the next use of the map drops the entry, and only then can a new tree take the address,
    /// with no entry left to find. Each new tree below is dropped at the end of its turn, so the
    /// allocator is free to put the next one where it was.
    #[test]
    fn a_freed_trees_copy_never_goes_to_a_tree_at_its_address() {
        let tpl = Template::default();
        let old = marked("old");
        let addr = Arc::as_ptr(&old.props) as usize;
        drop(to_js(&old, &tpl));
        drop(old);
        let made: Vec<Arc<Props>> = (0..4_096).map(|_| Arc::new(Props::default())).collect();
        assert!(made.iter().all(|p| Arc::as_ptr(p) as usize != addr), "the address is held while the entry exists");
        drop(made);
        assert!(props_copies(&tpl).is_some_and(|c| c.is_empty()), "the next use drops the entry");
        for i in 0..4_096 {
            let node = marked(&format!("new {i}"));
            assert_eq!(to_js(&node, &tpl).props.attrs, node.props.attrs);
        }
    }

    /// An entry under a tree's address that was made from another tree is not that tree's copy:
    /// a lookup passes it by, and the snapshot's own lookup replaces it with the tree's copy.
    #[test]
    fn an_entry_made_from_another_tree_is_not_returned() {
        let tpl = Template::default();
        let node = marked("this");
        let other = Arc::new(Props { attrs: vec![("mark".into(), "other".into())], elements: Vec::new(), ..Default::default() });
        let gone = Arc::new(Props { attrs: vec![("mark".into(), "gone".into())], elements: Vec::new(), ..Default::default() });
        let key = Arc::as_ptr(&node.props) as usize;
        let mut copies = PropsCopies::new();
        // Its tree is alive but elsewhere.
        copies.insert(key, (Arc::downgrade(&other), Arc::new(convert_props(&other))));
        assert!(copy_of(&copies, &node.props).is_none());
        // Its tree is gone.
        copies.insert(key, (Arc::downgrade(&gone), Arc::new(convert_props(&gone))));
        drop(gone);
        assert!(copy_of(&copies, &node.props).is_none());
        // Through a snapshot: the stray entry is passed by and replaced.
        props_copies(&tpl).expect("the engine's map").insert(key, (Arc::downgrade(&other), Arc::new(convert_props(&other))));
        assert_eq!(to_js(&node, &tpl).props.attrs, node.props.attrs);
        assert!(props_copies(&tpl).and_then(|c| copy_of(&c, &node.props)).is_some_and(|c| c.attrs == node.props.attrs));
    }

    /// Trees of other templates (the template read again) that a snapshot met leave the map once
    /// they are gone: however many come and go, it holds the form's own trees and no more.
    #[test]
    fn the_map_does_not_grow_with_trees_that_are_gone() {
        let xml = r#"<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/"><subform name="form" layout="tb"><field name="a"><border><edge/></border></field><field name="b"/></subform></template>"#;
        let (tpl, _) = pdfcraft_xfa::parse(xml).unwrap();
        let live = pdfcraft_xfa::form_tree(&tpl, None, &Default::default());
        drop(to_js(&live.root, &tpl));
        let own = props_copies(&tpl).map_or(0, |c| c.len());
        assert!(own >= 3, "{own}");
        for _ in 0..500 {
            let (again, _) = pdfcraft_xfa::parse(xml).unwrap();
            drop(to_js(&pdfcraft_xfa::form_tree(&again, None, &Default::default()).root, &tpl));
        }
        assert_eq!(props_copies(&tpl).map_or(0, |c| c.len()), own);
    }

    /// The decoded content of every page of `bytes`, as text.
    fn page_ops(bytes: &[u8]) -> String {
        let doc = pdfcraft_cos::Document::open(Arc::new(bytes.to_vec())).unwrap();
        let mut out = String::new();
        for r in pdfcraft_annot::page_refs(&doc).unwrap() {
            let page = doc.get(r);
            let Some(contents) = page.as_dict().and_then(|d| d.get(b"Contents")).cloned() else { continue };
            for c in pdfcraft_cos::DecodeBudget::page().decode_contents(&doc, &contents).into_iter().flatten() {
                out.push_str(&String::from_utf8_lossy(&c));
            }
        }
        out
    }

    /// The scripted test form with the `hello` button's click script set to `click`, and the
    /// `legacy` button's (FormCalc) to `legacy`.
    fn with_scripts(click: &str, legacy: &str) -> Vec<u8> {
        let template = pdfcraft_xfa::fixtures::scripted_template()
            .replace(r#"xfa.host.messageBox("Hello " + qty.rawValue);"#, click)
            .replace(r#"$host.messageBox("FormCalc")"#, legacy);
        pdfcraft_xfa::fixtures::shell(&template)
    }

    /// The colour a click script gives a field's fill, as page content (0.2 0.4 0.6 is
    /// 51,102,153).
    const FILL: &str = "0.2 0.4 0.6 rg";

    /// `execValidate()` reports no success it didn't check (review of #7063, point 2): a
    /// field whose validation script fails (`qty` must be 100 or less) and a click that submits
    /// only when `execValidate()` says the form passes. The method runs neither the node's
    /// validation scripts nor its format tests, so it answers nothing (as before this series)
    /// and the guarded submit doesn't go ahead.
    #[test]
    fn exec_validate_never_answers_a_success_it_did_not_check() {
        let bytes = with_scripts(
            r#"qty.rawValue = 500; if (form.execValidate()) xfa.host.messageBox("submitted"); if (xfa.form.execValidate()) xfa.host.messageBox("submitted");"#,
            r#"$host.messageBox("FormCalc")"#,
        );
        let mut s = crate::Session::new();
        let id = s.open("validate.pdf", None, Arc::new(bytes), None).unwrap();
        let _ = s.take_js_output(id);
        let out = s.run_javascript(id, "", Some("hello")).unwrap();
        assert!(out.error.is_none(), "{out:?}");
        assert!(!out.alerts.iter().any(|m| m.text == "submitted"), "{:?}", out.alerts);
    }

    /// A click script's property changes take effect: the field it fills is drawn filled, the
    /// field it makes mandatory is Required, a tooltip is set; a later event's script reads them
    /// back; a colour that isn't one is refused with a note. Undo takes the whole event back,
    /// redo brings it again, and the saved file keeps it.
    #[test]
    fn property_changes_from_a_click_take_effect_and_are_kept() {
        let bytes = with_scripts(
            r#"qty.border.fill.color.value = "51,102,153"; qty.mandatory = "error"; price.assist.toolTip.value = "Unit price"; price.fontColor = "blue";"#,
            r#"$host.messageBox(concat(qty.border.fill.color.value, "|", qty.mandatory, "|", price.assist.toolTip.value))"#,
        );
        let mut s = crate::Session::new();
        let id = s.open("props.pdf", None, Arc::new(bytes), None).unwrap();
        let _ = s.take_js_output(id);
        let state = |s: &crate::Session| {
            let d = s.get(id).unwrap();
            let field = |n: &str| d.form.iter().find(|f| f.name.ends_with(n)).cloned().unwrap();
            (
                page_ops(&d.bytes).contains(FILL),
                field("qty").has(pdfcraft_forms::flags::REQUIRED),
                field("price").tooltip.clone(),
                pdfcraft_xfa::overrides(&pdfcraft_cos::Document::open(d.bytes.clone()).unwrap()).props().len(),
            )
        };
        let before = state(&s);
        assert_eq!(before, (false, false, None, 0));
        let out = s.run_javascript(id, "", Some("hello")).unwrap();
        assert!(out.error.is_none(), "{out:?}");
        let after = state(&s);
        assert_eq!(after, (true, true, Some("Unit price".to_string()), 2));
        assert!(out.console.iter().any(|l| l.contains("\"blue\" is not a colour")), "{out:?}");
        // One undo step.
        s.undo(id).unwrap();
        assert_eq!(state(&s), before);
        s.redo(id).unwrap();
        assert_eq!(state(&s), after);
        // Read back by a later event's script, in FormCalc.
        let out = s.run_javascript(id, "", Some("legacy")).unwrap();
        assert_eq!(out.alerts, [pdfcraft_js::Message::plain("51,102,153|error|Unit price")]);
        // Saved and opened again.
        let saved = s.save_bytes(id).unwrap();
        let mut again = crate::Session::new();
        let reopened = again.open("saved.pdf", None, saved, None).unwrap();
        let d = again.get(reopened).unwrap();
        assert!(page_ops(&d.bytes).contains(FILL));
        assert!(d.form.iter().find(|f| f.name.ends_with("qty")).unwrap().has(pdfcraft_forms::flags::REQUIRED));
        assert_eq!(d.form.iter().find(|f| f.name.ends_with("price")).unwrap().tooltip.as_deref(), Some("Unit price"));
        let out = again.run_javascript(reopened, "", Some("legacy")).unwrap();
        assert_eq!(out.alerts, [pdfcraft_js::Message::plain("51,102,153|error|Unit price")]);
    }

    /// The writes this form keeps without laying anything out again still reach the page when
    /// the event ends: a click script's tooltip is the widget's `/TU`, and `mandatory = "error"`
    /// (the validation's `nullTest`, XFA 3.3 p. 881) sets the field's Required flag (`/Ff` bit
    /// 2, ISO 32000-2 Table 226), in the document as written, before any save.
    #[test]
    fn tooltip_and_required_writes_reach_the_fields_when_the_event_ends() {
        let bytes = with_scripts(r#"price.assist.toolTip.value = "Unit price"; qty.mandatory = "error";"#, r#"$host.messageBox("FormCalc")"#);
        let mut s = crate::Session::new();
        let id = s.open("fields.pdf", None, Arc::new(bytes), None).unwrap();
        let written = |s: &crate::Session| {
            let doc = pdfcraft_cos::Document::open(s.get(id).unwrap().bytes.clone()).unwrap();
            let fields = pdfcraft_forms::fields(&doc);
            let field = |n: &str| fields.iter().find(|f| f.name.ends_with(n)).cloned().unwrap();
            (field("price").tooltip, field("qty").flags & pdfcraft_forms::flags::REQUIRED != 0)
        };
        assert_eq!(written(&s), (None, false));
        let out = s.run_javascript(id, "", Some("hello")).unwrap();
        assert!(out.error.is_none(), "{out:?}");
        assert_eq!(written(&s), (Some("Unit price".to_string()), true));
    }

    /// Scripts that colour fields when the form opens (as Ontario's forms do in FormCalc,
    /// `$.font.fill.color.value = "0,0,255"`, on hundreds of fields) lay the form out once, and
    /// the note opening leaves counts the changes.
    #[test]
    fn opening_scripts_that_change_properties_take_effect() {
        let template = pdfcraft_xfa::fixtures::scripted_template().replace(
            r#"<field name="price" w="2in" h="0.3in"><ui><numericEdit/></ui>"#,
            r#"<field name="price" w="2in" h="0.3in"><ui><numericEdit/></ui><event activity="initialize"><script>$.border.fill.color.value = "51,102,153"</script></event>"#,
        );
        let bytes = pdfcraft_xfa::fixtures::shell(&template);
        let mut doc = pdfcraft_cos::Document::open(Arc::new(bytes)).unwrap();
        pdfcraft_xfa::render_into(&mut doc).unwrap();
        assert!(!page_ops(&pdfcraft_cos::write_full(&doc, &Default::default()).unwrap()).contains(FILL));
        let tpl = template_of_doc(&doc);
        let mut out = JsOutput::default();
        let mut run = XfaRun {
            page_count: 1,
            out: &mut out,
            datasets: None,
            ran_away: false,
            time_scale: 1,
            highlight: false,
            answers: Default::default(),
            relaid: false,
            instances_removed: &mut Vec::new(),
        };
        let changes = on_open(&mut doc, &tpl, &mut run).unwrap();
        assert_eq!(changes.properties, 1, "{changes:?}");
        assert!(changes.describe().contains("1 changed property"));
        assert!(page_ops(&pdfcraft_cos::write_full(&doc, &Default::default()).unwrap()).contains(FILL));
    }

    fn template_of_doc(doc: &pdfcraft_cos::Document) -> Template {
        pdfcraft_xfa::template_of(doc).unwrap()
    }

    /// An unnamed subform shares its named parent's SOM path, and the form gives it no
    /// property change of its own: a script's write to it is refused with a note, not kept (and
    /// drawn, read back and saved) as the parent's.
    #[test]
    fn a_write_to_an_unnamed_subform_is_not_kept_as_its_parents() {
        let template = pdfcraft_xfa::fixtures::scripted_template()
            .replace(r#"<field name="hello""#, r#"<subform layout="tb"><field name="hello""#)
            .replace(
                r#"xfa.host.messageBox("Hello " + qty.rawValue);</script></event></field>"#,
                r#"this.parent.fillColor = "51,102,153"; this.parent.border.edge.thickness = "2pt"; xfa.host.messageBox(this.parent.className + "|" + this.parent.fillColor + "|" + this.parent.parent.fillColor);</script></event></field></subform>"#,
            );
        let mut s = crate::Session::new();
        let id = s.open("unnamed.pdf", None, Arc::new(pdfcraft_xfa::fixtures::shell(&template)), None).unwrap();
        let _ = s.take_js_output(id);
        let out = s.run_javascript(id, "", Some("hello")).unwrap();
        assert!(out.error.is_none(), "{out:?}");
        let d = s.get(id).unwrap();
        let kept = pdfcraft_xfa::overrides(&pdfcraft_cos::Document::open(d.bytes.clone()).unwrap()).props().len();
        assert_eq!(kept, 0, "nothing kept under the parent's path");
        assert!(!page_ops(&d.bytes).contains(FILL), "the parent is not filled");
        assert_eq!(out.console.iter().filter(|l| l.contains("its template makes once")).count(), 2, "{out:?}");
        let [alert] = out.alerts.as_slice() else { panic!("{out:?}") };
        assert!(alert.text.starts_with("subform|") && !alert.text.contains("51,102,153"), "{alert:?}");
    }

    /// An object numbered after a repeating subform of its name has the SOM path the subform's
    /// next instance takes (`row[1]`, XFA 3.3 ch. 3, pp. 94-95), and the form keeps no property
    /// change there, as it could not keep it for one of the two. A script asks the form the
    /// same question before it writes, by the template and not by the objects there now: with
    /// one row, where the object alone has the path, its write is still refused with a note and
    /// read back as it was, rather than read back as set and then left out by the form.
    #[test]
    fn a_script_reads_back_no_change_at_a_path_the_next_row_would_share() {
        const TAIL: &str = r#"<subform name="row" layout="row"><field name="item" h="0.3in"><ui><textEdit/></ui></field><field name="amount" h="0.3in"><ui><numericEdit/></ui></field><field name="unit" h="0.3in"><ui><textEdit/></ui></field></subform>"#;
        const ROWS_END: &str = "</field>\n   </subform>\n  </subform>";
        const LATER: &str = "form[0].page1[0].table[0].row[1]";
        let template =
            pdfcraft_xfa::fixtures::scripted_template().replace(ROWS_END, &format!("</field>\n   </subform>{TAIL}\n  </subform>")).replace(
                r#"xfa.host.messageBox("Hello " + qty.rawValue);"#,
                r#"var tail = xfa.resolveNode("table.row[1]"); var before = tail.border.edge.thickness + "/" + tail.item.font.size;
tail.border.edge.thickness = "3pt"; tail.item.font.size = "20pt";
xfa.host.messageBox(tail.unit.name + "|" + (tail.border.edge.thickness + "/" + tail.item.font.size === before));"#,
            );
        assert!(template.contains(TAIL) && template.contains("tail.item.font.size = "));
        let mut s = crate::Session::new();
        let id = s.open("tail.pdf", None, Arc::new(pdfcraft_xfa::fixtures::shell(&template)), None).unwrap();
        let doc = pdfcraft_cos::Document::open(s.get(id).unwrap().bytes.clone()).unwrap();
        let tpl = template_of_doc(&doc);
        // One row and the object after it: each path has one object now, and the object's two
        // are the next row's as well.
        let soms: Vec<String> = pdfcraft_xfa::fields_by_som(&doc).into_keys().filter(|som| som.contains(".table[0].")).collect();
        for som in ["row[0].item[0]", "row[0].amount[0]", "row[1].item[0]", "row[1].amount[0]", "row[1].unit[0]"] {
            assert_eq!(soms.iter().filter(|s| s.ends_with(&format!(".table[0].{som}"))).count(), 1, "{som}: {soms:?}");
        }
        assert_eq!(soms.len(), 5, "{soms:?}");
        assert!(pdfcraft_xfa::som_is_shared(&tpl, LATER) && pdfcraft_xfa::som_is_shared(&tpl, &format!("{LATER}.item[0]")));
        assert!(!pdfcraft_xfa::som_is_shared(&tpl, "form[0].page1[0].table[0].row[0]"));
        let _ = s.take_js_output(id);
        let out = s.run_javascript(id, "", Some("hello")).unwrap();
        assert!(out.error.is_none(), "{out:?}");
        assert_eq!(out.alerts, [pdfcraft_js::Message::plain("unit|true")], "the object after the rows, read back as it was: {out:?}");
        assert_eq!(out.console.iter().filter(|l| l.contains("its template makes once")).count(), 2, "{out:?}");
        let kept = pdfcraft_xfa::overrides(&pdfcraft_cos::Document::open(s.get(id).unwrap().bytes.clone()).unwrap());
        assert!(kept.props().is_empty(), "{:?}", kept.props());
    }

    /// Two `verified` subforms, each in an unnamed subform of one container (corpus form 052,
    /// Ontario Works 0983), are `…tax[0].verified[0]` and `…tax[0].verified[1]`: same-named
    /// objects are numbered through unnamed subforms (XFA 3.3 "Transparent Nodes", p. 95,
    /// Example 3.12). Each check box's initialize script colours its own font, and the form
    /// keeps each change at its own path. An unnamed check box in each instead is the one
    /// `field[0]` of its `verified`, a path of its own too.
    #[test]
    fn named_objects_numbered_apart_by_xfa_keep_their_property_writes() {
        let open = |name: &str| {
            let box_ = format!(
                r#"<field {name} w="1in" h="0.3in"><ui><checkButton/></ui><items><integer>1</integer><integer>0</integer></items><event activity="initialize"><script contentType="application/x-javascript">this.font.fill.color.value = "0,0,255";</script></event></field>"#
            );
            let one = format!(r#"<subform layout="tb"><subform name="verified" layout="tb">{box_}</subform></subform>"#);
            let template = pdfcraft_xfa::fixtures::scripted_template()
                .replace(r#"<field name="hello""#, &format!(r#"<subform name="tax" layout="tb">{one}{one}</subform><field name="hello""#));
            let mut s = crate::Session::new();
            let id = s.open("tax.pdf", None, Arc::new(pdfcraft_xfa::fixtures::shell(&template)), None).unwrap();
            let out = s.take_js_output(id);
            let kept = pdfcraft_xfa::overrides(&pdfcraft_cos::Document::open(s.get(id).unwrap().bytes.clone()).unwrap());
            (kept, out)
        };
        for (name, last) in [(r#"name="yes""#, "yes[0]"), ("", "field[0]")] {
            let (kept, out) = open(name);
            assert_eq!(kept.props().len(), 2, "{name}: one change each: {:?}", kept.props());
            for k in 0..2 {
                let som = format!("form[0].page1[0].tax[0].verified[{k}].{last}");
                let colour = kept.props().get(&som).and_then(|m| m.get("font#0/fill#0/color#0@value"));
                assert_eq!(colour.map(String::as_str), Some("0,0,255"), "{som}: {kept:?}");
            }
            assert!(!out.console.iter().any(|l| l.contains("SOM path")), "{name}: {out:?}");
        }
    }

    /// Unnamed fields of one container share their SOM path (`…field[0]`), which the form keeps
    /// property changes by: a script's change to one of them would restyle, require and save
    /// every one. It is refused with a note instead, by the scripting host and by the form, and
    /// nothing is drawn or kept; named, the same two fields take the change on the one written
    /// to. A change the file holds at such a path is not applied either.
    #[test]
    fn a_change_to_one_of_several_unnamed_fields_is_not_kept_for_all() {
        let fields = |a: &str, b: &str| {
            format!(
                r#"<field {a} w="2in" h="0.3in"><ui><textEdit/></ui></field><field {b} w="2in" h="0.3in"><ui><textEdit/></ui><event activity="initialize"><script contentType="application/x-javascript">this.border.fill.color.value = "51,102,153"; this.mandatory = "error";</script></event></field><field name="hello""#
            )
        };
        let open = |a: &str, b: &str| {
            let template = pdfcraft_xfa::fixtures::scripted_template().replace(r#"<field name="hello""#, &fields(a, b));
            let mut s = crate::Session::new();
            let id = s.open("unnamed.pdf", None, Arc::new(pdfcraft_xfa::fixtures::shell(&template)), None).unwrap();
            let out = s.take_js_output(id);
            (s, id, out)
        };
        let required = |d: &crate::Document| d.form.iter().filter(|f| f.flags & pdfcraft_forms::flags::REQUIRED != 0).count();
        let (s, id, _) = open(r#"name="u1""#, r#"name="u2""#);
        let d = s.get(id).unwrap();
        assert_eq!(page_ops(&d.bytes).matches(FILL).count(), 1, "named: the one written to");
        assert_eq!(required(d), 1);
        let (s, id, out) = open("", "");
        let d = s.get(id).unwrap();
        assert_eq!(page_ops(&d.bytes).matches(FILL).count(), 0, "unnamed: on neither");
        let kept = pdfcraft_xfa::overrides(&pdfcraft_cos::Document::open(d.bytes.clone()).unwrap());
        assert!(kept.props().is_empty(), "{:?}", kept.props());
        // Refused by the scripting host, or by the form when the host lets it through.
        assert!(out.console.iter().any(|l| l.contains("SOM path")), "{out:?}");
        assert_eq!(required(d), 0);

        // A file holding a change at that path, as one saved elsewhere could: left out, and said.
        let mut doc = pdfcraft_cos::Document::open(d.bytes.clone()).unwrap();
        let mut ov = pdfcraft_xfa::Overrides::default();
        ov.set_prop("form[0].page1[0].field[0]", "border#0/fill#0/color#0", Some("value"), "51,102,153").unwrap();
        ov.set_prop("form[0].page1[0].qty[0]", "assist#0/toolTip#0", None, "kept").unwrap();
        pdfcraft_xfa::set_overrides(&mut doc, &ov).unwrap();
        let tpl = template_of_doc(&doc);
        let read = pdfcraft_xfa::overrides_of(&doc, &tpl);
        assert_eq!(read.props().keys().collect::<Vec<_>>(), ["form[0].page1[0].qty[0]"]);
        assert_eq!(read.dropped, 1);
        let bytes = pdfcraft_cos::write_full(&doc, &pdfcraft_cos::SaveOptions::default()).unwrap();
        let mut again = crate::Session::new();
        let id = again.open("held.pdf", None, Arc::new(bytes), None).unwrap();
        assert_eq!(page_ops(&again.get(id).unwrap().bytes).matches(FILL).count(), 0, "not drawn from the file");
    }

    /// The form keeps property changes only for objects its template makes once. A script's
    /// write to a field of a row that may repeat is refused with a note, by the scripting host
    /// and by the form: the script reads the property as it was, the field is not filled or made
    /// Required, and nothing is kept for it, while the same writes to a field outside the rows
    /// are kept. A change the file holds for a row's field is not applied either, and said.
    #[test]
    fn a_property_write_inside_a_row_that_may_repeat_is_not_kept() {
        const AMOUNT: &str = "form[0].page1[0].table[0].row[0].amount[0]";
        const QTY: &str = "form[0].page1[0].qty[0]";
        let bytes = with_scripts(
            r#"var a = table.resolveNode("row[0]").amount; a.mandatory = "error"; a.border.fill.color.value = "51,102,153"; qty.mandatory = "error"; xfa.host.messageBox(a.mandatory + "|" + qty.mandatory);"#,
            "",
        );
        let mut s = crate::Session::new();
        let id = s.open("rows.pdf", None, Arc::new(bytes), None).unwrap();
        let _ = s.take_js_output(id);
        let out = s.run_javascript(id, "", Some("hello")).unwrap();
        assert!(out.error.is_none(), "{out:?}");
        assert_eq!(out.alerts, [pdfcraft_js::Message::plain("disabled|error")], "{out:?}");
        let refused: Vec<&String> = out.console.iter().filter(|l| l.contains("its template makes once")).collect();
        assert_eq!(refused.len(), 2, "{out:?}");
        assert!(refused.iter().all(|l| l.contains(AMOUNT)), "{out:?}");
        // The SOM paths of the fields that are Required, and of the property changes kept.
        let state = |s: &crate::Session, id: crate::DocId| {
            let d = s.get(id).unwrap();
            let doc = pdfcraft_cos::Document::open(d.bytes.clone()).unwrap();
            let mut required: Vec<String> = pdfcraft_xfa::fields_by_som(&doc)
                .iter()
                .filter(|(_, name)| d.form.iter().any(|f| &f.name == *name && f.has(pdfcraft_forms::flags::REQUIRED)))
                .map(|(som, _)| som.clone())
                .collect();
            required.sort();
            let kept: Vec<String> = pdfcraft_xfa::overrides(&doc).props().keys().cloned().collect();
            (required, kept, page_ops(&d.bytes).matches(FILL).count())
        };
        let after = state(&s, id);
        assert_eq!(after, (vec![QTY.to_string()], vec![QTY.to_string()], 0));
        // The file as it is now, opened again, is the same form.
        let bytes = s.get(id).unwrap().bytes.clone();
        let mut again = crate::Session::new();
        let reopened = again.open("rows-again.pdf", None, bytes.clone(), None).unwrap();
        assert_eq!(state(&again, reopened), after);

        // A file holding a change for the row's field, as one saved elsewhere could: left out, and
        // said.
        let mut doc = pdfcraft_cos::Document::open(bytes).unwrap();
        let mut ov = pdfcraft_xfa::Overrides::default();
        ov.set_prop(AMOUNT, "border#0/fill#0/color#0", Some("value"), "51,102,153").unwrap();
        ov.set_prop(QTY, "assist#0/toolTip#0", None, "kept").unwrap();
        pdfcraft_xfa::set_overrides(&mut doc, &ov).unwrap();
        let tpl = template_of_doc(&doc);
        let read = pdfcraft_xfa::overrides_of(&doc, &tpl);
        assert_eq!(read.props().keys().collect::<Vec<_>>(), [QTY]);
        assert_eq!(read.dropped, 1);
        let bytes = pdfcraft_cos::write_full(&doc, &pdfcraft_cos::SaveOptions::default()).unwrap();
        let mut held = crate::Session::new();
        let id = held.open("held.pdf", None, Arc::new(bytes), None).unwrap();
        assert_eq!(page_ops(&held.get(id).unwrap().bytes).matches(FILL).count(), 0, "not drawn from the file");
    }

    /// A header row named as the rows after it are takes the first number of the name (XFA 3.3
    /// pp. 94-95), so the repeating row's first instance is `row[1]` and its data the second
    /// `row`. The data nodes before a subform's number are not instances of it: a value typed
    /// in the first row shows one row, a click adds one, a script removes one and the row after
    /// it moves up with its value, and the saved form opens the same. With the header and the
    /// rows side by side, and each in an unnamed subform of the table.
    #[test]
    fn rows_numbered_after_a_header_of_their_name_are_typed_in_added_and_removed() {
        const HEADER: &str = r#"<subform name="row" layout="row"><field name="head" h="0.3in"><ui><textEdit/></ui></field><field name="unit" h="0.3in"><ui><textEdit/></ui></field></subform>"#;
        const HEAD: &str = "form[0].page1[0].table[0].row[0].head[0]";
        let legacy = r#"table._row.removeInstance(0)
$host.messageBox(concat(table._row.count, "|", table.row[0].head, "|", table.row[1].amount))"#;
        let side_by_side = pdfcraft_xfa::fixtures::scripted_template()
            .replace(
                r#"<subform name="row" layout="row"><occur min="1" max="-1"/>"#,
                &format!(r#"{HEADER}<subform name="row" layout="row"><occur min="1" max="-1"/>"#),
            )
            .replace(r#"$host.messageBox("FormCalc")"#, legacy);
        let in_unnamed = side_by_side
            .replace(
                r#"<subform name="table" layout="table" columnWidths="3in 2in">"#,
                r#"<subform name="table" layout="tb"><subform layout="table" columnWidths="3in 2in">"#,
            )
            .replace(
                r#"</subform><subform name="row" layout="row"><occur"#,
                r#"</subform></subform><subform layout="table" columnWidths="3in 2in"><subform name="row" layout="row"><occur"#,
            )
            .replace("   </subform>\n  </subform>\n  <field name=\"grand\"", "   </subform>\n  </subform></subform>\n  <field name=\"grand\"");
        assert!(side_by_side.contains(HEADER) && side_by_side.contains("removeInstance(0)"));
        assert!(in_unnamed.contains("</subform></subform><subform layout") && in_unnamed.contains("</subform></subform>\n  <field"));
        let amount = |row: usize| format!("form[0].page1[0].table[0].row[{row}].amount[0]");
        // The header's value, and each row's amount by its SOM path.
        let state = |s: &crate::Session, id| {
            let doc = pdfcraft_cos::Document::open(s.get(id).unwrap().bytes.clone()).unwrap();
            let mut rows: Vec<(String, String)> = Vec::new();
            let mut head = None;
            for (som, name) in pdfcraft_xfa::fields_by_som(&doc) {
                if som.contains(".amount[") {
                    rows.push((som, value_of(s, id, &name)));
                } else if som == HEAD {
                    head = Some(value_of(s, id, &name));
                }
            }
            rows.sort();
            (head, rows)
        };
        let type_at = |s: &mut crate::Session, id, som: &str, value: &str| {
            let doc = pdfcraft_cos::Document::open(s.get(id).unwrap().bytes.clone()).unwrap();
            let name = pdfcraft_xfa::fields_by_som(&doc).into_iter().find(|(x, _)| x == som).map(|(_, n)| n).unwrap();
            s.apply(id, crate::Edit::SetFieldValue { name, value: pdfcraft_forms::FieldValue::Text(value.into()) }).unwrap();
        };
        let rows = |values: &[(usize, &str)]| values.iter().map(|(row, v)| (amount(*row), v.to_string())).collect::<Vec<_>>();
        for (shape, template) in [("side by side", side_by_side), ("in unnamed subforms", in_unnamed)] {
            let mut s = crate::Session::new();
            let id = s.open("rows.pdf", None, Arc::new(pdfcraft_xfa::fixtures::shell(&template)), None).unwrap();
            assert_eq!(state(&s, id), (Some(String::new()), rows(&[(1, "")])), "{shape}");
            type_at(&mut s, id, HEAD, "Item");
            type_at(&mut s, id, &amount(1), "5");
            assert_eq!(state(&s, id), (Some("Item".into()), rows(&[(1, "5")])), "{shape}: the header's data is no row");
            let mut again = crate::Session::new();
            let reopened = again.open("typed.pdf", None, s.save_bytes(id).unwrap(), None).unwrap();
            assert_eq!(state(&again, reopened), (Some("Item".into()), rows(&[(1, "5")])), "{shape}: nor when the form is opened again");
            s.run_javascript(id, "", Some("addRow")).unwrap();
            assert_eq!(state(&s, id), (Some("Item".into()), rows(&[(1, "5"), (2, "")])), "{shape}: a click adds one row");
            type_at(&mut s, id, &amount(2), "7");
            let typed = state(&s, id);
            assert_eq!(typed, (Some("Item".into()), rows(&[(1, "5"), (2, "7")])), "{shape}");
            let _ = s.take_js_output(id);
            let out = s.run_javascript(id, "", Some("legacy")).unwrap();
            assert_eq!(out.alerts, [pdfcraft_js::Message::plain("1|Item|7")], "{shape}: {out:?}");
            let removed = state(&s, id);
            assert_eq!(removed, (Some("Item".into()), rows(&[(1, "7")])), "{shape}: the first row went, the second took its number");
            s.undo(id).unwrap();
            assert_eq!(state(&s, id), typed, "{shape}");
            s.redo(id).unwrap();
            assert_eq!(state(&s, id), removed, "{shape}");
            let mut again = crate::Session::new();
            let reopened = again.open("saved.pdf", None, s.save_bytes(id).unwrap(), None).unwrap();
            assert_eq!(state(&again, reopened), removed, "{shape}: saved and opened again");
        }
    }

    /// How often a subform occurs is not a property scripts may change: a write to `occur` is
    /// refused and said, the script reads it as it was, the instance manager allows what the
    /// template does, and nothing is kept.
    #[test]
    fn a_scripts_write_to_occur_is_refused_and_said() {
        let template = pdfcraft_xfa::fixtures::scripted_template().replace(r#"<occur min="1" max="-1"/>"#, r#"<occur min="1" max="2"/>"#).replace(
            r#"xfa.host.messageBox("Hello " + qty.rawValue);"#,
            r#"var before = table.row.occur.max; table.row.occur.max = "4"; table.occur.max = "3"; xfa.host.messageBox(before + "|" + table.row.occur.max + "|" + table.occur.max);"#,
        );
        let mut s = crate::Session::new();
        let id = s.open("rows.pdf", None, Arc::new(pdfcraft_xfa::fixtures::shell(&template)), None).unwrap();
        let _ = s.take_js_output(id);
        let out = s.run_javascript(id, "", Some("hello")).unwrap();
        assert!(out.error.is_none(), "{out:?}");
        assert_eq!(out.alerts, [pdfcraft_js::Message::plain("2|2|1")], "{out:?}");
        // The row's as any change inside a subform that may repeat, the table's (made once) by
        // the rule itself.
        let said = |what: &str| out.console.iter().filter(|l| l.contains(what)).count();
        assert_eq!(
            (said("occur#0 max not set"), said("its template makes once"), said("occur#0 is not a property scripts may change")),
            (2, 1, 1),
            "{out:?}"
        );
        for _ in 0..3 {
            s.run_javascript(id, "", Some("addRow")).unwrap();
        }
        assert_eq!(s.get(id).unwrap().form.iter().filter(|f| f.name.contains("amount")).count(), 2, "the template's maximum");
        let doc = pdfcraft_cos::Document::open(s.get(id).unwrap().bytes.clone()).unwrap();
        assert!(pdfcraft_xfa::overrides(&doc).props().is_empty());
    }

    /// A script reads back a property change exactly when the form keeps it: of the values a
    /// script writes to a property, some the form takes and some it refuses, the form holds
    /// the last one the script read back once the event ends (none when it read back none).
    /// The checks live on either side of the layering line; this is the end-to-end check that
    /// they agree.
    #[test]
    fn a_script_reads_back_a_property_change_exactly_when_the_form_keeps_it() {
        const QTY: &str = "form[0].page1[0].qty[0]";
        const ROW: &str = "form[0].page1[0].table[0].row[0]";
        const TABLE: &str = "form[0].page1[0].table[0]";
        /// The object's SOM, its expression, the property's path and attribute, the member
        /// written, and the value.
        type Case = (&'static str, &'static str, &'static str, Option<&'static str>, &'static str, &'static str);
        let cases: &[Case] = &[
            (QTY, "qty.border.fill.color", "border#0/fill#0/color#0", Some("value"), "value", "255,0,0"),
            (QTY, "qty.border.fill.color", "border#0/fill#0/color#0", Some("value"), "value", " 1 , 2 , 3 "),
            (QTY, "qty.border.fill.color", "border#0/fill#0/color#0", Some("value"), "value", "red"),
            (QTY, "qty.border.fill.color", "border#0/fill#0/color#0", Some("value"), "value", "1,2"),
            (QTY, "qty.border.fill.color", "border#0/fill#0/color#0", Some("value"), "value", "NaN,0,0"),
            (QTY, "qty.border.edge", "border#0/edge#0", Some("thickness"), "thickness", "0.5pt"),
            (QTY, "qty.border.edge", "border#0/edge#0", Some("thickness"), "thickness", "2em"),
            (QTY, "qty.border.edge", "border#0/edge#0", Some("thickness"), "thickness", "thick"),
            (QTY, "qty.border.edge", "border#0/edge#0", Some("thickness"), "thickness", "NaNpt"),
            (QTY, "qty.font", "font#0", Some("size"), "size", "12pt"),
            (QTY, "qty.font", "font#0", Some("size"), "size", "large"),
            (QTY, "qty.margin", "margin#0", Some("leftInset"), "leftInset", "3mm"),
            (QTY, "qty.para", "para#0", Some("tabDefault"), "tabDefault", "0.25in"),
            (QTY, "qty.validate", "validate#0", Some("nullTest"), "nullTest", "error"),
            (QTY, "qty.assist.toolTip", "assist#0/toolTip#0", None, "value", "Help"),
            (QTY, "qty.validate.script", "validate#0/script#0", None, "value", "true"),
            (QTY, "qty.bind", "bind#0", Some("match"), "match", "none"),
            (ROW, "table.row.occur", "occur#0", Some("max"), "max", "1.5"),
            (ROW, "table.row.occur", "occur#0", Some("max"), "max", "7"),
            (TABLE, "table.break", "break#0", Some("before"), "before", "pageArea"),
        ];
        let writes: String = cases
            .iter()
            .map(|(_, obj, _, _, member, value)| {
                format!("try {{ {obj}.{member} = {value:?}; r.push(String({obj}.{member}) === {value:?} ? 1 : 0); }} catch (e) {{ r.push(2); }}\n")
            })
            .collect();
        let template = pdfcraft_xfa::fixtures::scripted_template()
            .replace(r#"xfa.host.messageBox("Hello " + qty.rawValue);"#, &format!("var r = [];\n{writes}xfa.host.messageBox(r.join(\"\"));"));
        let mut s = crate::Session::new();
        let id = s.open("refuse.pdf", None, Arc::new(pdfcraft_xfa::fixtures::shell(&template)), None).unwrap();
        let _ = s.take_js_output(id);
        let out = s.run_javascript(id, "", Some("hello")).unwrap();
        assert!(out.error.is_none(), "{out:?}");
        let [alert] = out.alerts.as_slice() else { panic!("{out:?}") };
        // For each write, whether the script read back what it wrote (1), another value (0), or
        // failed to write or read (2).
        let read: Vec<char> = alert.text.chars().collect();
        assert_eq!(read.len(), cases.len(), "{read:?}");
        let ov = pdfcraft_xfa::overrides(&pdfcraft_cos::Document::open(s.get(id).unwrap().bytes.clone()).unwrap());
        assert!(read.contains(&'1') && read.contains(&'0'), "values taken and refused both tried: {read:?}");
        // By object and property, the last value the script read back.
        let mut last: std::collections::BTreeMap<(&str, String), Option<&str>> = Default::default();
        for ((som, _, path, attr, _, value), back) in cases.iter().zip(&read) {
            let slot = last.entry((*som, pdfcraft_xfa::restyle::prop_key(path, *attr))).or_default();
            if *back == '1' {
                *slot = Some(*value);
            }
        }
        for ((som, key), expected) in last {
            let kept = ov.props().get(som).and_then(|m| m.get(&key)).map(String::as_str);
            assert_eq!(kept, expected, "{som} {key}");
        }
    }

    /// A form keeps so many property changes. A script's change past them is left out and one
    /// message says so, with the limits it names; the next script reads the form's value, not
    /// the one that was left out. One object's own limit is another matter: the scripting host
    /// refuses a change past it and names that limit, and other objects still take theirs.
    #[test]
    fn changes_past_the_forms_and_one_objects_limits_are_left_out_and_named() {
        const QTY: &str = "form[0].page1[0].qty[0]";
        const PRICE: &str = "form[0].page1[0].price[0]";
        let per_object = pdfcraft_xfa::restyle::MAX_PROP_CHANGES_PER_OBJECT;
        let per_form = pdfcraft_xfa::restyle::MAX_PROP_OVERRIDES;
        let extra: String = (0..per_form / per_object + 1).map(|i| format!(r#"<field name="x{i}" w="1in" h="0.2in"/>"#)).collect();
        let template = pdfcraft_xfa::fixtures::scripted_template().replace(r#"<field name="qty""#, &format!(r#"{extra}<field name="qty""#)).replace(
            r#"xfa.host.messageBox("Hello " + qty.rawValue);"#,
            r#"var before = price.font.size; qty.font.size = "20pt"; price.font.size = "20pt"; xfa.host.messageBox(String(before));"#,
        );
        assert!(template.contains("price.font.size") && template.contains(r#"<field name="x0""#));
        let fill = |ov: &mut pdfcraft_xfa::Overrides, som: &str, n: usize| {
            for i in 0..n {
                ov.set_prop(som, &format!("extras#0/text#{}", i % 8), Some(&format!("a{i}")), "1").unwrap();
            }
        };
        let open = |ov: &pdfcraft_xfa::Overrides| {
            let mut doc = pdfcraft_cos::Document::open(Arc::new(pdfcraft_xfa::fixtures::shell(&template))).unwrap();
            pdfcraft_xfa::set_overrides(&mut doc, ov).unwrap();
            let bytes = pdfcraft_cos::write_full(&doc, &pdfcraft_cos::SaveOptions::default()).unwrap();
            let mut s = crate::Session::new();
            let id = s.open("full.pdf", None, Arc::new(bytes), None).unwrap();
            let _ = s.take_js_output(id);
            (s, id)
        };
        let kept = |s: &crate::Session, id| pdfcraft_xfa::overrides(&pdfcraft_cos::Document::open(s.get(id).unwrap().bytes.clone()).unwrap());
        let said = |out: &pdfcraft_js::Outcome| {
            out.error.iter().chain(&out.console).cloned().collect::<Vec<_>>().join(
                "
",
            )
        };

        // One object full: its change is refused by name, the other object's is kept.
        let mut ov = pdfcraft_xfa::Overrides::default();
        fill(&mut ov, QTY, per_object);
        let (mut s, id) = open(&ov);
        let out = s.run_javascript(id, "", Some("hello")).unwrap();
        assert!(said(&out).contains(&format!("more than {per_object} properties of one object")), "{out:?}");
        assert!(!said(&out).contains("later changes are left out"), "{out:?}");
        let now = kept(&s, id);
        assert_eq!(now.props().get(QTY).map(|m| (m.len(), m.contains_key("font#0@size"))), Some((per_object, false)));
        assert_eq!(now.props().get(PRICE).and_then(|m| m.get("font#0@size")).map(String::as_str), Some("20pt"));

        // The form full: neither change is kept, and one message names the form's limits.
        let mut ov = pdfcraft_xfa::Overrides::default();
        for i in 0..per_form / per_object {
            fill(&mut ov, &format!("form[0].page1[0].x{i}[0]"), per_object);
        }
        fill(&mut ov, &format!("form[0].page1[0].x{}[0]", per_form / per_object), per_form % per_object);
        let (mut s, id) = open(&ov);
        let count = |ov: &pdfcraft_xfa::Overrides| ov.props().values().map(|m| m.len()).sum::<usize>();
        assert_eq!(count(&kept(&s, id)), per_form, "the file's changes are all read");
        let first = s.run_javascript(id, "", Some("hello")).unwrap();
        let limits =
            format!("({per_form} changes, {} KiB of them); later changes are left out", pdfcraft_xfa::restyle::MAX_PROP_OVERRIDE_BYTES / 1024);
        assert_eq!(said(&first).matches(&limits).count(), 1, "{first:?}");
        let now = kept(&s, id);
        assert_eq!(count(&now), per_form);
        assert!(!now.props().contains_key(QTY) && !now.props().contains_key(PRICE), "{:?}", now.props().keys().rev().take(3).collect::<Vec<_>>());
        // The next script reads what the form has.
        let second = s.run_javascript(id, "", Some("hello")).unwrap();
        assert_eq!(second.alerts, first.alerts, "{second:?}");
        assert!(second.alerts.iter().all(|a| a.text != "20pt") && second.alerts.len() == 1, "{second:?}");
    }

    /// A field's click script reads its own and other objects' properties through a laid-out
    /// dynamic form: template values, the spec's defaults, and a write read back.
    #[test]
    fn a_click_script_reads_field_properties() {
        let template = pdfcraft_xfa::fixtures::scripted_template()
            .replace(
                r#"<field name="hello" w="1in" h="0.3in"><ui><button/></ui>"#,
                r#"<field name="hello" w="1in" h="0.3in"><ui><button/></ui><border><fill><color value="200,200,255"/></fill></border>"#,
            )
            .replace(
                r#"xfa.host.messageBox("Hello " + qty.rawValue);"#,
                r#"qty.validate.nullTest = "error"; xfa.host.messageBox([this.ui.oneOfChild.className, this.border.fill.color.value, this.border.presence, qty.ui.oneOfChild.className, qty.validate.message.text.value, qty.validate.nullTest, table.row.occur.max, more.ui.oneOfChild.className, this.isPropertySpecified("border"), qty.isPropertySpecified("border")].join("|"));"#,
            );
        let mut s = crate::Session::new();
        let id = s.open("props.pdf", None, Arc::new(pdfcraft_xfa::fixtures::shell(&template)), None).unwrap();
        let _ = s.take_js_output(id);
        let out = s.run_javascript(id, "", Some("hello")).unwrap();
        assert!(out.error.is_none(), "{out:?}");
        assert_eq!(
            out.alerts,
            [pdfcraft_js::Message::plain("button|200,200,255|visible|numericEdit|Quantity must be 100 or less|error|-1|checkButton|true|false")]
        );
        assert!(s.take_js_output(id).errors.is_empty());
    }

    fn field(obj: pdfcraft_cos::ObjRef, kind: pdfcraft_forms::FieldKind, value: &[&str]) -> pdfcraft_forms::Field {
        pdfcraft_forms::Field {
            name: "f".into(),
            obj,
            kind,
            value: value.iter().map(|v| (*v).to_owned()).collect(),
            default: Vec::new(),
            flags: 0,
            max_len: None,
            options: Vec::new(),
            selected: Vec::new(),
            single_value_is_array: false,
            da: String::new(),
            quadding: 0,
            tooltip: None,
            widgets: Vec::new(),
            actions: pdfcraft_forms::af::Actions::default(),
            button: None,
        }
    }

    /// A field dictionary whose `/V` is `v`, with a SOM path.
    fn field_dict(doc: &mut pdfcraft_cos::Document, v: Option<pdfcraft_cos::Object>) -> pdfcraft_cos::ObjRef {
        let mut d = pdfcraft_cos::Dict::new();
        if let Some(v) = v {
            d.set(b"V".to_vec(), v);
        }
        d.set(pdfcraft_xfa::SOM_KEY.to_vec(), pdfcraft_cos::Object::String(pdfcraft_cos::PdfString::text("form[0].f[0]")));
        doc.add(d)
    }

    #[test]
    fn changed_values_are_found_in_place() {
        use pdfcraft_cos::{Object as O, PdfString};
        use pdfcraft_forms::FieldKind as K;
        let s = |t: &str| O::String(PdfString::text(t));
        let mut doc = pdfcraft_cos::Document::new_empty();
        let same = |doc: &mut pdfcraft_cos::Document, kind, old: &[&str], v: Option<O>| {
            let r = field_dict(doc, v);
            let dict = doc.get(r);
            value_unchanged(doc, &field(r, kind, old), dict.as_dict().and_then(|d| d.get(b"V")))
        };
        // Text: the first value only, an absent or non-text value being empty.
        assert!(same(&mut doc, K::Text, &["Café"], Some(s("Café"))));
        assert!(!same(&mut doc, K::Text, &["Café"], Some(s("Cafe"))));
        assert!(same(&mut doc, K::Text, &[], None));
        assert!(same(&mut doc, K::Text, &[], Some(s(""))));
        assert!(!same(&mut doc, K::Text, &["a"], None));
        assert!(same(&mut doc, K::Text, &["a", "b"], Some(O::Array(vec![s("a"), s("c")]))));
        // A value given by reference is followed.
        let inner = doc.add(s("日本"));
        assert!(same(&mut doc, K::Text, &["日本"], Some(O::Ref(inner))));
        assert!(!same(&mut doc, K::Combo, &["日"], Some(O::Ref(inner))));
        // Combo box: one value.
        assert!(same(&mut doc, K::Combo, &["Two"], Some(s("Two"))));
        assert!(!same(&mut doc, K::Combo, &["Two"], Some(s("Three"))));
        assert!(!same(&mut doc, K::Combo, &[], Some(s("Two"))));
        assert!(!same(&mut doc, K::Combo, &["Two"], None));
        // List box: every pick, in order, by count; non-strings in the array are skipped.
        let picks = |v: &[&str]| O::Array(v.iter().map(|t| s(t)).collect());
        assert!(same(&mut doc, K::List, &["a", "b"], Some(picks(&["a", "b"]))));
        assert!(!same(&mut doc, K::List, &["a", "b"], Some(picks(&["b", "a"]))));
        assert!(!same(&mut doc, K::List, &["a", "b"], Some(picks(&["a"]))));
        assert!(!same(&mut doc, K::List, &["a"], Some(picks(&["a", "b"]))));
        assert!(!same(&mut doc, K::List, &["a", "b"], Some(picks(&["a", "c"]))));
        assert!(same(&mut doc, K::List, &[], Some(picks(&[]))));
        let item = doc.add(s("b"));
        assert!(same(&mut doc, K::List, &["a", "b"], Some(O::Array(vec![s("a"), O::Int(3), O::Ref(item)]))));
        // Check box: a state name, Off for none.
        assert!(same(&mut doc, K::CheckBox, &["Yes"], Some(O::name("Yes"))));
        assert!(!same(&mut doc, K::CheckBox, &["Yes"], Some(O::name("Off"))));
        assert!(same(&mut doc, K::CheckBox, &[], Some(O::name("Off"))));
        assert!(!same(&mut doc, K::CheckBox, &[], Some(O::name("Yes"))));
        assert!(!same(&mut doc, K::CheckBox, &["Yes"], Some(O::name("On"))));
    }

    #[test]
    fn unchanged_values_return_before_the_template_is_read() {
        use pdfcraft_cos::{Object as O, PdfString};
        use pdfcraft_forms::FieldKind as K;
        // Laid out, but with no XFA packets: reading the template fails.
        let mut doc = pdfcraft_cos::Document::new_empty();
        let mut acro = pdfcraft_cos::Dict::new();
        acro.set(pdfcraft_xfa::LAYOUT_KEY.to_vec(), pdfcraft_cos::Dict::new());
        let acro = doc.add(acro);
        let root = doc.root().unwrap_or_else(|| panic!("no catalog"));
        let mut catalog = doc.get(root).as_dict().cloned().unwrap_or_default();
        catalog.set(b"AcroForm".to_vec(), O::Ref(acro));
        doc.set(root, catalog);
        assert!(pdfcraft_xfa::existing_layout(&doc).is_some());
        let text = field_dict(&mut doc, Some(O::String(PdfString::text("same"))));
        let list = field_dict(&mut doc, Some(O::Array(vec![O::String(PdfString::text("a")), O::String(PdfString::text("b"))])));
        let check = field_dict(&mut doc, Some(O::name("Yes")));
        let before = [field(text, K::Text, &["same"]), field(list, K::List, &["a", "b"]), field(check, K::CheckBox, &["Yes"])];
        assert_eq!(relayout_changed_text(&mut doc, None, &before), Ok(None));
        // A changed pick reaches the template, which this document doesn't have.
        let before = [field(text, K::Text, &["same"]), field(list, K::List, &["b", "a"]), field(check, K::CheckBox, &["Yes"])];
        assert!(relayout_changed_text(&mut doc, None, &before).is_err());
    }

    fn type_into(s: &mut crate::Session, id: crate::DocId, field: &str, value: &str) {
        let name = s.get(id).unwrap().form.iter().find(|f| f.name.ends_with(field)).unwrap().name.clone();
        s.apply(id, crate::Edit::SetFieldValue { name, value: pdfcraft_forms::FieldValue::Text(value.into()) }).unwrap();
    }

    fn value_of(s: &crate::Session, id: crate::DocId, field: &str) -> String {
        s.get(id).unwrap().form.iter().find(|f| f.name.ends_with(field)).unwrap().value.join("\n")
    }

    /// The script test's message is the one the field's exit script leaves, from the first
    /// entry on: the live form keeps the message it was built with, and a message change alone
    /// doesn't build it again.
    #[test]
    fn the_script_tests_message_is_the_one_the_exit_script_sets() {
        let template = r##"<?xml version="1.0" encoding="UTF-8"?>
<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/">
<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/">
<subform name="form" layout="tb">
 <pageSet><pageArea name="p"><contentArea x="0.5in" y="0.5in" w="7.5in" h="10in"/><medium short="8.5in" long="11in"/></pageArea></pageSet>
 <subform name="s" layout="tb">
  <field name="M1" w="2in" h="0.3in"><ui><textEdit/></ui><validate><script contentType="application/x-javascript">this.rawValue != "bad"</script><message><text name="scriptTest">Old message</text></message></validate>
   <event activity="exit"><script contentType="application/x-javascript">this.validationMessage = "New message";</script></event></field>
 </subform>
</subform>
</template>
</xdp:xdp>
"##;
        let mut s = crate::Session::new();
        let id = s.open("message.pdf", None, Arc::new(pdfcraft_xfa::fixtures::shell(template)), None).unwrap();
        let _ = s.take_js_output(id);
        let mut said = || {
            type_into(&mut s, id, "M1", "bad");
            s.take_js_output(id).alerts.into_iter().map(|m| m.text).collect::<Vec<_>>()
        };
        assert_eq!((said(), said()), (vec!["New message".to_string()], vec!["New message".to_string()]));
    }

    /// The script test's message is the one the test itself sets before it fails, as forms do
    /// in FormCalc (`$.validationMessage = "…"` then `0`): the message is read after the
    /// test runs, so an entry that passes says nothing and one that fails says what the test set.
    #[test]
    fn the_script_tests_message_is_the_one_the_test_sets() {
        let template = r##"<?xml version="1.0" encoding="UTF-8"?>
<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/">
<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/">
<subform name="form" layout="tb">
 <pageSet><pageArea name="p"><contentArea x="0.5in" y="0.5in" w="7.5in" h="10in"/><medium short="8.5in" long="11in"/></pageArea></pageSet>
 <subform name="s" layout="tb">
  <field name="M1" w="2in" h="0.3in"><ui><textEdit/></ui><validate><script contentType="application/x-formcalc">if ($.rawValue == "bad") then
  $.validationMessage = "Set by the test"
  0
else
  1
endif</script><message><text name="scriptTest">Old message</text></message></validate></field>
 </subform>
</subform>
</template>
</xdp:xdp>
"##;
        let mut s = crate::Session::new();
        let id = s.open("message.pdf", None, Arc::new(pdfcraft_xfa::fixtures::shell(template)), None).unwrap();
        let _ = s.take_js_output(id);
        let mut said = |value: &str| {
            type_into(&mut s, id, "M1", value);
            s.take_js_output(id).alerts.into_iter().map(|m| m.text).collect::<Vec<_>>()
        };
        assert_eq!((said("good"), said("bad")), (Vec::<String>::new(), vec!["Set by the test".to_string()]));
    }

    /// A caption's colour, a check box's on value and a choice list that stops taking typed text,
    /// set by a click (round two of the property writes): drawn and on the fields, one undo
    /// step, and kept through save and reopen; a later FormCalc script reads the caption's back.
    #[test]
    fn caption_and_item_changes_from_a_click_take_effect_and_are_kept() {
        let template = pdfcraft_xfa::fixtures::scripted_template().replace(
            r#"<field name="note" w="4in" h="0.3in"><ui><textEdit/></ui>"#,
            r#"<field name="note" w="4in" h="0.3in"><ui><choiceList textEntry="1"/></ui><items><text>A</text><text>B</text></items>"#,
        );
        let template = template
            .replace(r#"<subform name="details" layout="tb" presence="hidden">"#, r#"<subform name="details" layout="tb">"#)
            .replace(
                r#"xfa.host.messageBox("Hello " + qty.rawValue);"#,
                r#"price.caption.font.fill.color.value = "244,15,55"; price.caption.font.posture = "italic"; if (more.items.nodes.item(0).value == "1") more.items.nodes.item(0).value = "Yes"; details.note.ui.choiceList.textEntry = "0"; details.presence = "visible";"#,
            )
            .replace(
                r#"$host.messageBox("FormCalc")"#,
                r#"$host.messageBox(concat(price.caption.font.fill.color.value, "|", price.caption.font.posture))"#,
            );
        let mut s = crate::Session::new();
        let id = s.open("captions.pdf", None, Arc::new(pdfcraft_xfa::fixtures::shell(&template)), None).unwrap();
        let _ = s.take_js_output(id);
        // The caption's red text, the check box's on state, whether the list takes typed text.
        let state = |s: &crate::Session| {
            let d = s.get(id).unwrap();
            let field = |n: &str| d.form.iter().find(|f| f.name.ends_with(n)).cloned().unwrap();
            let on = field("more").widgets.iter().find_map(|w| w.on_state.clone());
            (page_ops(&d.bytes).contains("0.957 0.059 0.216 rg"), on, field("note").has(pdfcraft_forms::flags::EDIT))
        };
        let before = state(&s);
        assert_eq!(before, (false, Some("1".to_string()), true));
        let out = s.run_javascript(id, "", Some("hello")).unwrap();
        assert!(out.error.is_none(), "{out:?}");
        let after = state(&s);
        assert_eq!(after, (true, Some("Yes".to_string()), false));
        s.undo(id).unwrap();
        assert_eq!(state(&s), before);
        s.redo(id).unwrap();
        assert_eq!(state(&s), after);
        let out = s.run_javascript(id, "", Some("legacy")).unwrap();
        assert_eq!(out.alerts, [pdfcraft_js::Message::plain("244,15,55|italic")]);
        let saved = s.save_bytes(id).unwrap();
        let mut again = crate::Session::new();
        let reopened = again.open("saved.pdf", None, saved, None).unwrap();
        let d = again.get(reopened).unwrap();
        assert!(page_ops(&d.bytes).contains("0.957 0.059 0.216 rg"));
        assert_eq!(d.form.iter().find(|f| f.name.ends_with("more")).unwrap().widgets.iter().find_map(|w| w.on_state.clone()), Some("Yes".into()));
        let out = again.run_javascript(reopened, "", Some("legacy")).unwrap();
        assert_eq!(out.alerts, [pdfcraft_js::Message::plain("244,15,55|italic")]);
    }

    /// A script that hides every object and colours a field, saved and opened again, keeps both:
    /// the property change waits under its hidden object and shows again with it. Fields bound to
    /// one data value (`bind match="global"`) share the value, not the property change.
    #[test]
    fn property_changes_survive_hide_all_and_stay_off_globally_bound_fields() {
        let template = pdfcraft_xfa::fixtures::scripted_template()
            .replace(
                r#"<field name="note" w="4in" h="0.3in"><ui><textEdit/></ui>"#,
                r#"<field name="note" w="4in" h="0.3in"><ui><textEdit/></ui><bind match="global"/>"#,
            )
            .replace(
                r#"<subform name="table" layout="table" columnWidths="3in 2in">"#,
                r#"<field name="note" w="4in" h="0.3in"><ui><textEdit/></ui><bind match="global"/></field><subform name="table" layout="table" columnWidths="3in 2in">"#,
            )
            .replace(
                r#"xfa.host.messageBox("Hello " + qty.rawValue);"#,
                r#"details.note.fillColor = "51,102,153"; details.presence = "visible"; var all = xfa.form.form.page1.nodes; for (var i = 0; i &lt; all.length; i++) { if (all.item(i).className != "field" || all.item(i).name != "legacy") all.item(i).presence = "hidden"; }"#,
            )
            .replace(r#"$host.messageBox("FormCalc")"#, r#"page1.qty.presence = "visible"
page1.details.presence = "visible"
page1.note.presence = "visible""#);
        let mut s = crate::Session::new();
        let id = s.open("hidden.pdf", None, Arc::new(pdfcraft_xfa::fixtures::shell(&template)), None).unwrap();
        let _ = s.take_js_output(id);
        let out = s.run_javascript(id, "", Some("hello")).unwrap();
        assert!(out.error.is_none(), "{out:?}");
        let d = s.get(id).unwrap();
        assert!(!page_ops(&d.bytes).contains(FILL), "hidden: nothing drawn");
        let kept = pdfcraft_xfa::overrides(&pdfcraft_cos::Document::open(d.bytes.clone()).unwrap());
        assert_eq!(kept.props().keys().cloned().collect::<Vec<_>>(), ["form[0].page1[0].details[0].note[0]"], "{out:?}");
        let saved = s.save_bytes(id).unwrap();
        let mut again = crate::Session::new();
        let reopened = again.open("saved.pdf", None, saved, None).unwrap();
        assert!(!page_ops(&again.get(reopened).unwrap().bytes).contains(FILL));
        let out = again.run_javascript(reopened, "", Some("legacy")).unwrap();
        assert!(out.error.is_none(), "{out:?}");
        let d = again.get(reopened).unwrap();
        let ops = page_ops(&d.bytes);
        assert_eq!(ops.matches(FILL).count(), 1, "shown again, the one field filled; its globally bound twin is not");
        let saved = again.save_bytes(reopened).unwrap();
        let doc = pdfcraft_cos::Document::open(saved).unwrap();
        assert_eq!(pdfcraft_xfa::overrides(&doc).props().len(), 1);
    }

    /// A later script of the same event reads a radio button's value as the form gives it once
    /// an earlier one changed the button's on value (its items): the form is built again for
    /// such a change, as it is for the next event, not only refreshed.
    #[test]
    fn a_later_script_reads_a_value_an_items_change_moved() {
        let template = r##"<?xml version="1.0" encoding="UTF-8"?>
<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/">
<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/">
<subform name="form" layout="tb">
 <pageSet><pageArea name="p"><contentArea x="0.5in" y="0.5in" w="7.5in" h="10in"/><medium short="8.5in" long="11in"/></pageArea></pageSet>
 <subform name="s" layout="tb">
  <exclGroup name="g" layout="lr-tb">
   <field name="a" w="1in" h="0.3in"><ui><checkButton shape="round"/></ui><items><text>1</text></items></field>
   <field name="b" w="1in" h="0.3in"><ui><checkButton shape="round"/></ui><items><text>2</text></items></field>
  </exclGroup>
  <field name="pick" w="1in" h="0.3in"><ui><button/></ui><event activity="click"><script contentType="application/x-javascript">g.rawValue = "1";</script></event></field>
  <field name="go" w="1in" h="0.3in"><ui><button/></ui>
   <event activity="click"><script contentType="application/x-javascript">g.a.items.nodes.item(0).value = "9";</script></event>
   <event activity="click"><script contentType="application/x-javascript">xfa.host.messageBox("[" + g.a.rawValue + "]");</script></event>
  </field>
 </subform>
</subform>
</template>
</xdp:xdp>
"##;
        let mut s = crate::Session::new();
        let id = s.open("radio.pdf", None, Arc::new(pdfcraft_xfa::fixtures::shell(template)), None).unwrap();
        s.apply(id, crate::Edit::XfaEvent { som: "form[0].s[0].pick[0]".into(), activity: "click".into() }).unwrap();
        let _ = s.take_js_output(id);
        s.apply(id, crate::Edit::XfaEvent { som: "form[0].s[0].go[0]".into(), activity: "click".into() }).unwrap();
        let alerts: Vec<String> = s.take_js_output(id).alerts.iter().map(|m| m.text.clone()).collect();
        // The group still holds "1", which is no longer the button's on value: not chosen.
        assert_eq!(alerts, ["[null]"]);
    }

    /// The form keeps exactly the changes the scripting host lets a script make: what
    /// `Overrides::set_prop` keeps (its own checks and budgets, on a form keeping nothing yet) is
    /// what the host's check (`pdfcraft-xfa-rules`) accepts, for values taken and refused alike.
    /// The rules themselves are tested in `pdfcraft-xfa-rules`, and a script's write end to end
    /// in `a_script_reads_back_a_property_change_exactly_when_the_form_keeps_it`.
    #[test]
    fn the_form_keeps_what_the_scripting_host_lets_through() {
        let cases: [(&str, Option<&str>, &str); 16] = [
            ("border#0/fill#0/color#0", Some("value"), "51,102,153"),
            ("border#0/fill#0/color#0", Some("value"), "red"),
            ("border#0/fill#0/color#0", Some("value"), "NaN,0,0"),
            ("font#0", Some("size"), "12pt"),
            ("font#0", Some("size"), "1e309in"),
            ("caption#0", Some("reserve"), "-5in"),
            ("assist#0/toolTip#0", None, "tip"),
            ("occur#0", Some("max"), "3"),
            ("occur#0", Some("max"), "three"),
            ("items#0/integer#999", None, "1"),
            ("items#0/integer#1000", None, "1"),
            ("border#0/edge#4", Some("thickness"), "1pt"),
            ("nowhere#0", Some("x"), "1"),
            ("ui#0/textEdit#0/comb#0", Some("numberOfCells"), "-1"),
            ("a#0/b#0/c#0/d#0/e#0/f#0/g#0/h#0/i#0", None, "deep"),
            ("value#0", Some("override"), "1"),
        ];
        let mut refused = 0;
        for (path, attr, value) in cases {
            let script = pdfcraft_js::xfa::property_value_ok(path, attr, value);
            let mut ov = pdfcraft_xfa::Overrides::default();
            assert_eq!(script.is_ok(), ov.set_prop("form[0].s[0].f[0]", path, attr, value).is_ok(), "{path} {attr:?} {value:?}");
            refused += usize::from(script.is_err());
        }
        assert!((4..12).contains(&refused), "both kinds are judged: {refused} refused");
    }

    /// A script never reads back a property change the form refuses: on a field already holding
    /// the 64 changes the form keeps for one object (made by its opening script), a later
    /// script's write to another property is left out, and it reads the property as it was.
    #[test]
    fn a_write_past_the_objects_limit_is_not_read_back() {
        assert_eq!(pdfcraft_js::xfa::MAX_CHANGES_PER_OBJECT, pdfcraft_xfa::restyle::MAX_PROP_CHANGES_PER_OBJECT);
        let template = r##"<?xml version="1.0" encoding="UTF-8"?>
<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/">
<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/">
<subform name="form" layout="tb">
 <pageSet><pageArea name="p"><contentArea x="0.5in" y="0.5in" w="7.5in" h="10in"/><medium short="8.5in" long="11in"/></pageArea></pageSet>
 <subform name="s" layout="tb">
  <field name="full" w="2in" h="0.3in"><ui><textEdit/></ui><font typeface="Arial" size="10pt"/>
   <event activity="initialize"><script contentType="application/x-javascript">for (var i = 0; i &lt; 64; i++) { this.font["x" + i] = "1"; }</script></event>
   <event activity="click"><script contentType="application/x-javascript">this.font.size = "20pt"; this.font.x3 = "2"; xfa.host.messageBox(this.font.size + "|" + this.font.x3);</script></event>
  </field>
 </subform>
</subform>
</template>
</xdp:xdp>
"##;
        let mut s = crate::Session::new();
        let id = s.open("full.pdf", None, Arc::new(pdfcraft_xfa::fixtures::shell(template)), None).unwrap();
        let _ = s.take_js_output(id);
        s.apply(id, crate::Edit::XfaEvent { som: "form[0].s[0].full[0]".into(), activity: "click".into() }).unwrap();
        let alerts: Vec<String> = s.take_js_output(id).alerts.iter().map(|m| m.text.clone()).collect();
        assert_eq!(alerts, ["10pt|2"], "the size is left out, the change to a kept property is not");
        let doc = pdfcraft_cos::Document::open(s.get(id).unwrap().bytes.clone()).unwrap();
        let kept = pdfcraft_xfa::overrides(&doc).props().get("form[0].s[0].full[0]").cloned().unwrap_or_default();
        assert_eq!(kept.len(), 64);
        assert_eq!(kept.get("font#0@x3").map(String::as_str), Some("2"));
        assert!(!kept.contains_key("font#0@size"));
    }

    /// Hostile property writes leave the form whole: absurd sizes and reserves, NaN and infinite
    /// measurements, an item past the reader's list, deep paths and a write to every field many
    /// times over are refused or clamped, with nothing past the form's limits kept.
    #[test]
    fn hostile_property_writes_from_scripts_are_bounded() {
        let script = r#"
            price.caption.reserve = "1e308in"; price.caption.reserve = "NaNpt"; price.caption.reserve = "-5in";
            price.font.size = "Infinity"; price.caption.font.size = "100000in";
            more.items.nodes.item(0).value = new Array(70000).join("x");
            for (var i = 0; i &lt; 20000; i++) { qty.border.fill.color.value = i % 255 + ",0,0"; price.assist.toolTip.value = "t" + i; }
            try { var p = qty.extras; for (var d = 0; d &lt; 40; d++) { p = p.getElement("extras", 0); } p.x = "1"; } catch (e) {}
            var q = qty.resolveNode("extras.extras.extras.extras.extras.extras.extras.extras.extras.extras"); if (q) q.x = "1";
        "#;
        let template = pdfcraft_xfa::fixtures::scripted_template().replace(r#"xfa.host.messageBox("Hello " + qty.rawValue);"#, script);
        let mut s = crate::Session::new();
        let id = s.open("hostile.pdf", None, Arc::new(pdfcraft_xfa::fixtures::shell(&template)), None).unwrap();
        let _ = s.take_js_output(id);
        let out = s.run_javascript(id, "", Some("hello")).unwrap();
        assert!(out.error.is_none(), "{out:?}");
        let d = s.get(id).unwrap();
        assert!(!d.form.is_empty(), "the form is still laid out: {out:?} {:?}", s.take_js_output(id));
        let doc = pdfcraft_cos::Document::open(d.bytes.clone()).unwrap();
        let ov = pdfcraft_xfa::overrides(&doc);
        assert!(ov.props().values().map(|m| m.len()).sum::<usize>() <= pdfcraft_xfa::restyle::MAX_PROP_OVERRIDES);
        assert!(ov.props().values().flat_map(|m| m.values()).all(|v| v.len() <= pdfcraft_xfa::restyle::MAX_PROP_VALUE));
        // The last tooltip wins; the 70,000-byte item text was cut to what a value keeps.
        let price = ov.props().get("form[0].page1[0].price[0]").cloned().unwrap_or_default();
        assert_eq!(price.get("assist#0/toolTip#0").map(String::as_str), Some("t19999"));
        let item = ov.props().get("form[0].page1[0].more[0]").and_then(|m| m.get("items#0/integer#0")).map_or(0, String::len);
        assert!(item < 70_000, "{item}");
        let saved = s.save_bytes(id).unwrap();
        let mut again = crate::Session::new();
        assert!(again.open("saved.pdf", None, saved, None).is_ok());
    }

    /// A form of `n` fields, each with an initialize script that colours it (a name holding a
    /// `.`, as CFIA 5800's `CheckList20.10` does, when `dotted`), opened: the live form built,
    /// the copies of it made for the scripts and the layouts, counted.
    fn opening_work(n: usize, dotted: bool) -> (usize, usize, usize) {
        let fields: String = (0..n)
            .map(|i| {
                let name = if dotted { format!("f{i}.x") } else { format!("f{i}") };
                format!(
                    r#"<field name="{name}" w="2in" h="0.3in"><ui><textEdit/></ui><event activity="initialize"><script contentType="application/x-javascript">this.border.fill.color.value = "51,102,153"; this.assist.toolTip.value = "Tip {i}";</script></event></field>"#
                )
            })
            .collect();
        work_of_opening(&fields, 2 * n)
    }

    /// A form of the `fields` given, opened: the live form built, the copies of it made for
    /// the scripts and the layouts, counted. Its scripts change `properties` properties.
    fn work_of_opening(fields: &str, properties: usize) -> (usize, usize, usize) {
        let template = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/">
<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/"><subform name="form" layout="tb">
<pageSet><pageArea name="p"><contentArea x="0.5in" y="0.5in" w="7.5in" h="10in"/><medium short="8.5in" long="11in"/></pageArea></pageSet>
{fields}</subform></template></xdp:xdp>"#
        );
        let mut doc = pdfcraft_cos::Document::open(Arc::new(pdfcraft_xfa::fixtures::shell(&template))).unwrap();
        pdfcraft_xfa::render_into(&mut doc).unwrap();
        let tpl = template_of_doc(&doc);
        let mut out = JsOutput::default();
        let mut run = XfaRun {
            page_count: 1,
            out: &mut out,
            datasets: None,
            ran_away: false,
            time_scale: 1000,
            highlight: false,
            answers: Default::default(),
            relaid: false,
            instances_removed: &mut Vec::new(),
        };
        let _ = counts::take();
        let changes = on_open(&mut doc, &tpl, &mut run).unwrap();
        assert_eq!(changes.properties, properties, "{changes:?} {:?}", out.console);
        counts::take()
    }

    /// The work an event does doesn't grow with the property changes its scripts make: two live
    /// forms (the one the scripts before the layout read, and the one layout:ready reads after
    /// it), one copy of it for the scripts and one layout, for 1 field's scripts or 200 (names
    /// holding a `.` too). Timing-independent: counts, not seconds.
    #[test]
    fn property_writes_dont_multiply_the_work_of_an_event() {
        for dotted in [false, true] {
            for n in [1, 200] {
                assert_eq!(opening_work(n, dotted), (2, 1, 1), "{n} fields, dotted names {dotted}");
            }
        }
    }

    /// The property changes handed to each later script with its copy of the form are bounded
    /// by what they hold, not only by their number: a form keeps one change of a property, but
    /// every write of it is handed on. 600 scripts each giving the first field another tool tip
    /// of 4,000 characters (2.4 MB together, under the number allowed) have the copy made
    /// again each time the changes pass [`MAX_PENDING_PROP_BYTES`], twice, rather than every
    /// script's start copying all of them. Every change is still made.
    #[test]
    fn long_property_changes_are_not_copied_for_every_script() {
        let pad = "x".repeat(4_000);
        let fields: String = (0..600)
            .map(|i| {
                format!(
                    r#"<field name="f{i}" w="2in" h="0.3in"><ui><textEdit/></ui><event activity="initialize"><script contentType="application/x-javascript">f0.assist.toolTip.value = "Tip {i}{pad}";</script></event></field>"#
                )
            })
            .collect();
        assert_eq!(work_of_opening(&fields, 600), (2, 3, 1));
    }

    /// A later script of the same event reads what an earlier one wrote to a property: the
    /// change goes with the copy of the form the later script is given.
    #[test]
    fn a_later_script_in_the_event_reads_an_earlier_scripts_property_change() {
        let template = r#"<?xml version="1.0" encoding="UTF-8"?>
<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/">
<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/"><subform name="form" layout="tb">
<pageSet><pageArea name="p"><contentArea x="0.5in" y="0.5in" w="7.5in" h="10in"/><medium short="8.5in" long="11in"/></pageArea></pageSet>
<field name="a" w="2in" h="0.3in"><ui><textEdit/></ui><event activity="initialize"><script contentType="application/x-javascript">b.border.fill.color.value = "51,102,153"; b.assist.toolTip.value = "Set by a";</script></event></field>
<field name="b" w="4in" h="0.3in"><ui><textEdit/></ui><event activity="initialize"><script contentType="application/x-javascript">this.rawValue = this.border.fill.color.value + "|" + this.assist.toolTip.value;</script></event></field>
</subform></template></xdp:xdp>"#;
        let mut s = crate::Session::new();
        let id = s.open("later.pdf", None, Arc::new(pdfcraft_xfa::fixtures::shell(template)), None).unwrap();
        let b = s.get(id).unwrap().form.iter().find(|f| f.name.ends_with('b')).map(|f| f.value.clone()).unwrap_or_default();
        assert_eq!(b, vec!["51,102,153|Set by a".to_string()]);
    }

    /// A later script of the event reads the change an earlier one made to a subform holding an
    /// unnamed one, which shares its SOM path: the change is handed to the named subform, not
    /// to the unnamed one inside it.
    #[test]
    fn a_later_script_reads_a_change_to_a_subform_holding_an_unnamed_one() {
        let template = r#"<?xml version="1.0" encoding="UTF-8"?>
<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/">
<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/"><subform name="form" layout="tb">
<pageSet><pageArea name="p"><contentArea x="0.5in" y="0.5in" w="7.5in" h="10in"/><medium short="8.5in" long="11in"/></pageArea></pageSet>
<field name="a" w="2in" h="0.3in"><ui><textEdit/></ui><event activity="initialize"><script contentType="application/x-javascript">s.assist.toolTip.value = "Set by a";</script></event></field>
<subform name="s" layout="tb"><subform layout="tb">
<field name="b" w="4in" h="0.3in"><ui><textEdit/></ui><event activity="initialize"><script contentType="application/x-javascript">this.rawValue = this.parent.parent.assist.toolTip.value + "|" + this.parent.assist.toolTip.value;</script></event></field>
</subform></subform>
</subform></template></xdp:xdp>"#;
        let mut s = crate::Session::new();
        let id = s.open("later.pdf", None, Arc::new(pdfcraft_xfa::fixtures::shell(template)), None).unwrap();
        let b = s.get(id).unwrap().form.iter().find(|f| f.name.ends_with('b')).map(|f| f.value.clone()).unwrap_or_default();
        assert_eq!(b, vec!["Set by a|".to_string()]);
    }

    /// The template of `tests/data/xfa-saved-numbered-by-container.pdf`: two `verified`
    /// subforms, each in an unnamed subform of `tax`, the first holding `yes` and `note`, the
    /// second `no`, `note` and a `lock` button whose click makes `no` read-only and its `note`
    /// invisible.
    const TWO_VERIFIED: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/">
<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/">
<subform name="form" layout="tb">
 <pageSet><pageArea name="p"><contentArea x="0.5in" y="0.5in" w="7.5in" h="10in"/><medium short="8.5in" long="11in"/></pageArea></pageSet>
 <subform name="tax" layout="tb">
  <subform layout="tb"><subform name="verified" layout="tb">
   <field name="yes" w="2in" h="0.3in"><ui><textEdit/></ui></field>
   <field name="note" w="2in" h="0.3in"><ui><textEdit/></ui></field>
  </subform></subform>
  <subform layout="tb"><subform name="verified" layout="tb">
   <field name="no" w="2in" h="0.3in"><ui><textEdit/></ui></field>
   <field name="note" w="2in" h="0.3in"><ui><textEdit/></ui></field>
   <field name="lock" w="1in" h="0.3in"><ui><button/></ui>
    <event activity="click"><script contentType="application/x-javascript">this.parent.no.access = "readOnly"; this.parent.note.presence = "invisible";</script></event></field>
  </subform></subform>
 </subform>
</subform>
</template>
</xdp:xdp>
"#;

    /// Each field of the live form `doc` gives scripts, in document order: its name, value,
    /// presence and access, as the template the document is read with lays them out.
    fn fields_in_order(doc: &pdfcraft_cos::Document) -> Vec<(String, String, String, String)> {
        fn walk(n: &FormNode, out: &mut Vec<(String, String, String, String)>, depth: usize) {
            if n.kind == Some(NodeKind::Field) {
                out.push((n.name.clone(), n.value.clone(), n.presence.clone(), n.access.clone()));
            }
            if depth < 64 {
                n.children.iter().for_each(|c| walk(c, out, depth + 1));
            }
        }
        let tpl = pdfcraft_xfa::template_of(doc).unwrap();
        let live = pdfcraft_xfa::form_tree(&tpl, pdfcraft_xfa::data_of(doc).as_ref(), &pdfcraft_xfa::overrides(doc));
        let mut out = Vec::new();
        walk(&live.root, &mut out, 0);
        out
    }

    fn row(name: &str, value: &str, presence: &str, access: &str) -> (String, String, String, String) {
        (name.into(), value.into(), presence.into(), access.into())
    }

    /// A file saved before same-named objects were numbered through unnamed subforms
    /// (`tests/data/xfa-saved-numbered-by-container.pdf`, saved by PdfCraft 0.23.1 from
    /// [`TWO_VERIFIED`] after typing `first` in `yes`, `typed` in `no`, and clicking `lock`)
    /// named both `verified` subforms `form[0].tax[0].verified[0]`. Its `/PCXfaOverrides` keys
    /// (`…verified[0].no[0]` read-only, `…verified[0].note[0]` invisible) and its data
    /// (`no` under the one `verified` node) were written by those paths, and its layout mark
    /// has no `/Numbering`. Opened now, every value and override lands on the objects it did:
    /// both notes invisible (one key named both), `no` read-only with its value, `yes` as
    /// typed; the layout keeps those paths. A form laid out now is numbered through the
    /// unnamed subforms, says so in its mark, and keeps each change at the object's own path.
    #[test]
    fn a_file_saved_with_paths_numbered_by_container_opens_as_it_was_saved() {
        let saved = include_bytes!("../tests/data/xfa-saved-numbered-by-container.pdf");
        let doc = pdfcraft_cos::Document::open(Arc::new(saved.to_vec())).unwrap();
        let ov = pdfcraft_xfa::overrides(&doc);
        assert_eq!(
            (ov.presence.keys().map(String::as_str).collect::<Vec<_>>(), ov.access.keys().map(String::as_str).collect::<Vec<_>>()),
            (vec!["form[0].tax[0].verified[0].note[0]"], vec!["form[0].tax[0].verified[0].no[0]"]),
            "the file is as that version saved it"
        );
        let as_saved = [
            row("yes", "first", "visible", "open"),
            row("note", "", "invisible", "open"),
            row("no", "typed", "visible", "readOnly"),
            row("note", "", "invisible", "open"),
            row("lock", "", "visible", "open"),
        ];
        assert_eq!(fields_in_order(&doc), as_saved, "read as it was saved");

        // Opened in a session: the widgets keep their paths and show the same values and access.
        let mut s = crate::Session::new();
        let id = s.open("saved.pdf", None, Arc::new(saved.to_vec()), None).unwrap();
        let opened = pdfcraft_cos::Document::open(s.get(id).unwrap().bytes.clone()).unwrap();
        let by_som = pdfcraft_xfa::fields_by_som(&opened);
        let widget = |som: &str| {
            let name = by_som.get(som).unwrap_or_else(|| panic!("{som}: {by_som:?}"));
            let f = s.get(id).unwrap().form.iter().find(|f| f.name == *name).unwrap();
            (f.value.join("\n"), f.read_only())
        };
        assert_eq!(widget("form[0].tax[0].verified[0].yes[0]"), ("first".to_string(), false));
        assert_eq!(widget("form[0].tax[0].verified[0].no[0]"), ("typed".to_string(), true));
        assert!(!by_som.keys().any(|som| som.contains("verified[1]")), "{by_som:?}");
        // Saved again, it is still read as it was.
        let again = pdfcraft_cos::Document::open(s.save_bytes(id).unwrap()).unwrap();
        assert_eq!(fields_in_order(&again), as_saved, "saved again");

        // The same steps on a form laid out now: each change at its own object's path.
        let mut s = crate::Session::new();
        let id = s.open("new.pdf", None, Arc::new(pdfcraft_xfa::fixtures::shell(TWO_VERIFIED)), None).unwrap();
        let doc = pdfcraft_cos::Document::open(s.get(id).unwrap().bytes.clone()).unwrap();
        let by_som = pdfcraft_xfa::fields_by_som(&doc);
        let name = |som: &str| by_som.get(som).cloned().unwrap_or_else(|| panic!("{som}: {by_som:?}"));
        for (som, value) in [("form[0].tax[0].verified[0].yes[0]", "first"), ("form[0].tax[0].verified[1].no[0]", "typed")] {
            s.apply(id, crate::Edit::SetFieldValue { name: name(som), value: pdfcraft_forms::FieldValue::Text(value.into()) }).unwrap();
        }
        let out = s.run_javascript(id, "", Some(&name("form[0].tax[0].verified[1].lock[0]"))).unwrap();
        assert!(out.error.is_none(), "{out:?}");
        let new = pdfcraft_cos::Document::open(s.save_bytes(id).unwrap()).unwrap();
        let ov = pdfcraft_xfa::overrides(&new);
        assert_eq!(
            (ov.presence.keys().map(String::as_str).collect::<Vec<_>>(), ov.access.keys().map(String::as_str).collect::<Vec<_>>()),
            (vec!["form[0].tax[0].verified[1].note[0]"], vec!["form[0].tax[0].verified[1].no[0]"])
        );
        assert_eq!(
            fields_in_order(&new),
            [
                row("yes", "first", "visible", "open"),
                row("note", "", "visible", "open"),
                row("no", "typed", "visible", "readOnly"),
                row("note", "", "invisible", "open"),
                row("lock", "", "visible", "open"),
            ]
        );
    }
}
