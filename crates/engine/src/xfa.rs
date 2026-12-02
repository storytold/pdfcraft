//! XFA scripting in the engine: a form's scripted events (initialize and calculate on open,
//! exit, validate and calculate after a field changes, click for buttons) run through
//! [`pdfcraft_js::xfa`] over the live form tree [`pdfcraft_xfa::form_tree`] builds, and what
//! they change or ask for is applied here: values go to the fields (and so to the datasets),
//! presence and access changes become overrides kept in the PDF, added or removed rows change
//! the datasets, and any of those lays the form out again.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use pdfcraft_js::xfa::{XfaDoc, XfaEffect, XfaEvent, XfaKind, XfaNode, XfaProp, XfaProps};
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
}

impl Changes {
    pub fn is_empty(&self) -> bool {
        self.values == 0 && self.rows == 0 && self.visibility == 0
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
        props: copies.get(&(Arc::as_ptr(&n.props) as usize)).cloned().unwrap_or_else(|| Arc::new(convert_props(&n.props))),
        formatted: n.display_picture.as_deref().and_then(|p| pdfcraft_xfa::formatted_value(p, &n.value)),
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

fn count_instances(root: &FormNode, parent_som: &str, name: &str) -> usize {
    let parent = if parent_som.is_empty() { Some(root) } else { find_container(root, parent_som, 0) };
    parent.map_or(0, |p| p.children.iter().filter(|c| c.name == name).count())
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
    /// A static form: its own AcroForm fields stand for the template's ([`static_fields`]), and what scripts change in
    /// its structure is shown on those fields rather than by laying it out again.
    static_form: bool,
    /// [`static_fields`], made with `by_som`.
    static_entries: Vec<(String, String, pdfcraft_cos::ObjRef)>,
}

impl<'a, 'b> Runner<'a, 'b> {
    /// A runner for one event on `doc` and its template, its scripts sharing `budget_ms`.
    fn new(doc: &'a mut pdfcraft_cos::Document, tpl: &'a Template, run: &'a mut XfaRun<'b>, budget_ms: u64) -> Self {
        let data = pdfcraft_xfa::data_of(doc);
        let ov = pdfcraft_xfa::overrides(doc);
        let static_form = is_static(doc);
        let budget_ms = budget_ms.saturating_mul(u64::from(run.time_scale));
        let mut r = Runner {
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
            session: None,
            changes: Changes::default(),
            numbered: HashSet::new(),
            embedded_changed: false,
            static_form,
            static_entries: Vec::new(),
        };
        if static_form {
            r.fill_from_fields();
        }
        r
    }

    /// A static form's fields may hold values its data doesn't (filled in a viewer that writes only the fields): the
    /// scripts read them too, in this run's copy of the data, written to the file only with what a script changes. A
    /// radio group is left out: its state is a button's position, not the item it saves.
    fn fill_from_fields(&mut self) {
        use pdfcraft_forms::FieldKind as K;
        self.by_som();
        let infos = self.fields().clone();
        let mut filled = false;
        for (som, name, _) in &self.static_entries {
            let Some(info) = infos.get(name) else { continue };
            if matches!(info.kind, K::PushButton | K::Signature | K::Radio) {
                continue;
            }
            let text = data_text(info);
            let path = pdfcraft_xfa::data_path(self.tpl, som);
            let data = self.data.get_or_insert_with(Default::default);
            if text.is_empty() || data.text_at(&path).is_some_and(|t| !t.is_empty()) {
                continue;
            }
            data.apply(&pdfcraft_xfa::DataOp::Value { path, text });
            filled = true;
        }
        if filled {
            self.invalidate();
        }
    }

    /// The live form no longer matches the data (its structure changed): rebuilt for the next
    /// script.
    fn invalidate(&mut self) {
        self.cached = None;
        self.js_root = None;
    }

    /// The script engine for this event.
    fn session(&mut self) -> &mut XfaSession {
        let doc_info = XfaDoc { file_name: String::new(), page: 0, page_count: self.run.page_count, highlight: self.run.highlight };
        let scale = self.run.time_scale;
        #[cfg(not(target_arch = "wasm32"))]
        let (prompts, asked) = (self.run.answers.prompts.clone(), Arc::clone(&self.run.answers.asked));
        self.session.get_or_insert_with(|| {
            let session = XfaSession::new(doc_info).with_time_scale(scale);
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
            // Every field bound to each SOM path: a static form's page-master copies share their master's.
            let mut all: Vec<(String, String)> = Vec::new();
            if self.static_form {
                let tpl = self.tpl;
                let entries = {
                    let live = self.live();
                    let live = live.clone();
                    static_fields(self.doc, tpl, &live)
                };
                for (som, name, object) in &entries {
                    self.objects_by_som.entry(som.clone()).or_insert(*object);
                    by_som.entry(som.clone()).or_insert_with(|| name.clone());
                    all.push((som.clone(), name.clone()));
                }
                self.static_entries = entries;
            } else {
                for (som, (name, object)) in pdfcraft_xfa::field_objects_by_som(self.doc) {
                    self.objects_by_som.insert(som.clone(), object);
                    all.push((som.clone(), name.clone()));
                    by_som.insert(som, name);
                }
            }
            let mut by_path: HashMap<pdfcraft_xfa::DataPath, Vec<String>> = HashMap::new();
            for (som, name) in &all {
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
            // Only a static form's /MaxLen may be Designer's, set where the template sets no maxChars; a laid-out form's
            // comes from maxChars, which holds its scripts too.
            let beyond_max_len = self.static_form;
            let changes: Vec<pdfcraft_forms::FieldChange> = std::mem::take(&mut self.field_changes)
                .into_iter()
                .map(|(name, value)| pdfcraft_forms::FieldChange { name, value: Some(value), beyond_max_len, ..Default::default() })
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
            // the reload drops what only a static form's fields hold: the later scripts still read it
            if self.static_form {
                self.fill_from_fields();
            }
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
        if self.static_form {
            // A static form's pages are its own: never laid out again, so no layout:ready rerun.
            self.flush()?;
            return self.show_static_overrides();
        }
        self.laid_out = true;
        self.flush()?;
        // Set before the layout: one that fails part way may already have replaced fields.
        self.run.relaid = true;
        self.embedded_changed = false;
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

    /// What scripts set on a static form's objects, shown on its own fields: presence as the widget's hidden flag, access
    /// as the field's read-only flag. Decided from the live form, which holds the template's settings with the scripts':
    /// a field a script's setting reaches is hidden when it or a container above it is not visible, read-only when it or
    /// a container is not open, and its flags change only where they differ. A radio group's buttons each take their own
    /// presence, on their own widget.
    fn show_static_overrides(&mut self) -> Result<(), String> {
        self.by_som();
        let entries = self.static_entries.clone();
        let (presence, access) = (self.ov.presence.clone(), self.ov.access.clone());
        // per entry: hidden, read-only, and each radio button's hidden; `None` where no script's setting reaches
        type Decided = (Option<bool>, Option<bool>, Vec<Option<bool>>);
        let decided: Vec<Decided> = {
            let live = self.live();
            let mut chains = HashMap::new();
            live_chains(&live.root, &mut Vec::new(), &mut chains, 0);
            let reached = |map: &std::collections::BTreeMap<String, String>, chain: &[&FormNode]| chain.iter().any(|n| map.contains_key(&n.som));
            let hides = |chain: &[&FormNode]| reached(&presence, chain).then(|| chain.iter().any(|n| n.presence != "visible"));
            entries
                .iter()
                .map(|(som, _, _)| {
                    let Some(chain) = chains.get(som.as_str()) else { return (None, None, Vec::new()) };
                    let read_only = reached(&access, chain).then(|| chain.iter().any(|n| n.access != "open"));
                    match chain.last().filter(|n| n.kind == Some(NodeKind::ExclGroup)) {
                        Some(group) => {
                            let buttons = group.children.iter().filter(|c| c.kind == Some(NodeKind::Field));
                            (None, read_only, buttons.map(|b| hides(&[chain.as_slice(), &[b]].concat())).collect())
                        }
                        None => (hides(chain), read_only, Vec::new()),
                    }
                })
                .collect()
        };
        let fields: HashMap<pdfcraft_cos::ObjRef, pdfcraft_forms::Field> = pdfcraft_forms::fields(self.doc).into_iter().map(|f| (f.obj, f)).collect();
        let mut changes = Vec::new();
        let mut widget_flags: Vec<(pdfcraft_cos::ObjRef, bool)> = Vec::new();
        for ((_, name, object), (hidden, read_only, buttons)) in entries.iter().zip(decided) {
            let Some(f) = fields.get(object) else { continue };
            for (w, h) in f.widgets.iter().zip(buttons) {
                if let Some(h) = h.filter(|h| *h != w.hidden) {
                    widget_flags.push((w.obj, h));
                }
            }
            let display = hidden.filter(|h| f.widgets.iter().any(|w| w.hidden != *h)).map(i32::from);
            let read_only = read_only.filter(|r| *r != f.read_only());
            if display.is_none() && read_only.is_none() {
                continue;
            }
            changes.push(pdfcraft_forms::FieldChange { name: name.clone(), object: Some(*object), display, read_only, ..Default::default() });
        }
        if !changes.is_empty() {
            pdfcraft_forms::apply_script_changes(self.doc, &changes, &mut pdfcraft_forms::NoScripts).map_err(|e| e.to_string())?;
        }
        for (obj, h) in widget_flags {
            // the annotation's Hidden flag (ISO 32000-2 Table 167, bit 2)
            let flags = self.doc.get(obj).as_dict().and_then(|d| d.get(b"F").and_then(|v| self.doc.resolve(v).as_int())).unwrap_or(0);
            let next = if h { flags | 2 } else { flags & !2 };
            if next != flags {
                self.doc.update_dict(obj, |d| d.set(b"F".to_vec(), pdfcraft_cos::Object::Int(next))).map_err(|e| e.to_string())?;
            }
        }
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
        // every field bound to a wanted path: a static form's page-master copies share their master's
        let listed: Option<Vec<String>> = targets.as_ref().map(|_| {
            if self.static_form {
                let mut names: Vec<String> = self.static_entries.iter().filter(|(som, _, _)| wanted(som)).map(|(_, f, _)| f.clone()).collect();
                names.dedup();
                names
            } else {
                by_som.iter().filter(|(som, _)| wanted(som)).map(|(_, f)| f.clone()).collect()
            }
        });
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

    /// Apply what a script of `ev` did. Returns whether the form has to be laid out again.
    fn apply_effects(&mut self, ev: &ScriptEvent, effects: &[XfaEffect]) -> Result<bool, String> {
        let mut relayout = false;
        // Instances of each repeating subform before the script ran, as the effects leave them.
        let mut counts: HashMap<(String, String), usize> = HashMap::new();
        {
            // A copy of the shared reference: `live()` borrows `self` mutably.
            let tpl = self.tpl;
            let live = self.live();
            for e in effects {
                if let XfaEffect::AddInstance { som } | XfaEffect::RemoveInstance { som } = e
                    && let Some((_, parent_som, name, _)) = split_instance(tpl, som)
                {
                    let have = count_instances(&live.root, &parent_som, &name);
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
                XfaEffect::AddInstance { som } | XfaEffect::RemoveInstance { som } if self.static_form => {
                    // A static form has a fixed layout: no field to add or take out.
                    self.console([format!("{} ({}): a static form can't add or remove {som}; ignored", ev.som, ev.activity)]);
                }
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
                let r = Arc::new(to_js(&self.live().root, tpl));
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
        let static_form = self.static_form;
        let f = self.fields().get(name)?;
        if before.is_some_and(|b| *b == f.value) {
            return None;
        }
        match f.kind {
            K::CheckBox => Some(som.to_string()),
            K::Radio if !static_form => {
                let on = f.value.first()?;
                f.buttons.iter().find(|(state, _)| state == on).map(|(_, button)| button.clone())
            }
            K::Radio => {
                // A static form's widgets carry no SOM path: the button now on is the group's field child at its
                // widget's position.
                f.value.first()?;
                let at = pdfcraft_forms::fields(self.doc)
                    .into_iter()
                    .find(|f| f.name == name)?
                    .widgets
                    .iter()
                    .position(|w| w.state.is_some() && w.state == w.on_state)?;
                let group = find_node(&self.live().root, som, 0).filter(|n| n.kind == Some(NodeKind::ExclGroup))?;
                group.children.iter().filter(|c| c.kind == Some(NodeKind::Field)).nth(at).map(|c| c.som.clone())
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
        if self.relayouts_skipped || self.relayout_owed || self.embedded_changed {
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

/// Each field and exclusion group of the live form by SOM path, with the nodes from the root down to it.
fn live_chains<'a>(n: &'a FormNode, above: &mut Vec<&'a FormNode>, out: &mut HashMap<&'a str, Vec<&'a FormNode>>, depth: usize) {
    if depth > 64 {
        return;
    }
    above.push(n);
    if matches!(n.kind, Some(NodeKind::Field | NodeKind::ExclGroup)) {
        out.entry(n.som.as_str()).or_insert_with(|| above.clone());
    } else {
        n.children.iter().for_each(|c| live_chains(c, above, out, depth + 1));
    }
    above.pop();
}

/// The node at SOM path `som` under `n`, searched at most 64 levels deep.
fn find_node<'a>(n: &'a FormNode, som: &str, depth: usize) -> Option<&'a FormNode> {
    if depth > 64 {
        return None;
    }
    if n.som == som {
        return Some(n);
    }
    n.children.iter().find_map(|c| find_node(c, som, depth + 1))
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
/// reads the new value. A validate script that answers false, or fails, shows its message; the
/// value stays, as Acrobat marks the field invalid rather than reverting it. `before` holds each
/// field's value before the edit: a check box or radio group set to the value it had runs no
/// click scripts, since nothing was clicked. A field named twice (a batch that sets it twice)
/// is compared the second time with what the first left, so it is clicked once at most. The
/// SOM paths whose exit scripts ran go into `exited`.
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
        // A static form's page-master copies share their master's SOM path under names of their own.
        let som = if r.static_form {
            r.by_som();
            r.static_entries.iter().find(|(_, f, _)| f == name).map(|(s, _, _)| s.clone())
        } else {
            r.by_som().iter().find(|(_, f)| *f == name).map(|(s, _)| s.clone())
        };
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
        for ev in r.events_of(&som, "validate") {
            let Some(o) = r.run(&ev, &value)? else { continue };
            if (o.result_bool == Some(false) || o.error.is_some()) && !value.trim().is_empty() {
                r.alert(crate::js::Message::plain(ev.message.clone().unwrap_or_else(|| format!("{name}: the value is not valid"))));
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

// ── static forms ─────────────────────────────────────────────────────────────────────────

/// A static XFA form keeps its own AcroForm fields, named by the template's SOM steps; PdfCraft did not lay it out.
fn is_static(doc: &pdfcraft_cos::Document) -> bool {
    pdfcraft_xfa::existing_layout(doc).is_none()
}

/// The named steps of a SOM path or a static form's field name, without their indexes: `form1[0].#subform[1].a\.b[2]`
/// gives `["form1", "a.b"]`. Unnamed containers (`#subform[1]`) are left out, as SOM leaves them out, and so are indexes,
/// which Designer counts across them.
fn som_key(name: &str) -> Vec<String> {
    let mut steps = Vec::new();
    let mut cur = String::new();
    let mut escaped = false;
    for c in name.chars() {
        if escaped {
            cur.push(c);
            escaped = false;
            continue;
        }
        match c {
            '\\' => escaped = true,
            '.' => steps.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    steps.push(cur);
    steps.into_iter().filter(|s| !s.starts_with('#')).map(|s| s.split('[').next().unwrap_or_default().to_string()).collect()
}

/// The fields of the live form a static form's AcroForm fields stand for: `(SOM path, field name, field object)`, in
/// the fields' order. A field whose name is a live object's path takes that object, when no field of the same named
/// steps goes through an unnamed subform (where Designer's indices and SOM's differ); any other takes the next live
/// field or exclusion group of its named steps not yet taken. One on a page master (named from the page set,
/// `form1[0].#pageSet[0].Page1[1].Print[0]`) takes the master's, which every page's copy shares. Fields with no match
/// are left out.
fn static_fields(doc: &pdfcraft_cos::Document, tpl: &Template, live: &LiveForm) -> Vec<(String, String, pdfcraft_cos::ObjRef)> {
    fn gather(n: &FormNode, out: &mut HashMap<Vec<String>, Vec<String>>, depth: usize) {
        if depth > 64 {
            return;
        }
        match n.kind {
            Some(NodeKind::Field | NodeKind::ExclGroup) => out.entry(som_key(&n.som)).or_default().push(n.som.clone()),
            _ => n.children.iter().for_each(|c| gather(c, out, depth + 1)),
        }
    }
    let mut by_key: HashMap<Vec<String>, Vec<String>> = HashMap::new();
    gather(&live.root, &mut by_key, 0);
    let areas: HashSet<&str> = tpl.root.page_set.iter().flat_map(|ps| ps.areas.iter().filter_map(|a| a.name.as_deref())).collect();
    let fields = pdfcraft_forms::fields(doc);
    // Designer numbers same-named objects inside each unnamed subform, SOM across them: a name's indices are the live
    // ones only when no field of the same named steps goes through an unnamed subform.
    let through_unnamed: HashSet<Vec<String>> = fields.iter().filter(|f| f.name.contains('#')).map(|f| som_key(&f.name)).collect();
    // which live objects of each key are taken, by position (two objects may share a path)
    let mut used: HashMap<Vec<String>, Vec<bool>> = HashMap::new();
    // first, every field the live object of exactly its name stands for, so no field matched in order takes it
    let mut exact: Vec<Option<usize>> = vec![None; fields.len()];
    for (k, f) in fields.iter().enumerate() {
        let key = som_key(&f.name);
        if f.name.contains('#') || through_unnamed.contains(&key) {
            continue;
        }
        let Some(soms) = by_key.get(&key) else { continue };
        let taken = used.entry(key).or_insert_with(|| vec![false; soms.len()]);
        if let Some(i) = soms.iter().enumerate().position(|(i, s)| *s == f.name && !taken.get(i).copied().unwrap_or(true)) {
            if let Some(t) = taken.get_mut(i) {
                *t = true;
            }
            exact[k] = Some(i);
        }
    }
    let mut out = Vec::new();
    for (k, f) in fields.iter().enumerate() {
        let key = som_key(&f.name);
        if let Some(soms) = by_key.get(&key) {
            // otherwise the next one of its steps not yet taken, in order
            let taken = used.entry(key).or_insert_with(|| vec![false; soms.len()]);
            let at = exact.get(k).copied().flatten().or_else(|| {
                let i = taken.iter().position(|t| !t)?;
                if let Some(t) = taken.get_mut(i) {
                    *t = true;
                }
                Some(i)
            });
            if let Some(som) = at.and_then(|i| soms.get(i)) {
                out.push((som.clone(), f.name.clone(), f.obj));
            }
            continue;
        }
        // Page-master content: its steps from the page area on, every copy the master's own.
        let master = (1..key.len()).find(|i| key.get(*i).is_some_and(|s| areas.contains(s.as_str())));
        if let Some(som) = master.and_then(|i| by_key.get(&key[i..])).and_then(|soms| soms.first()) {
            out.push((som.clone(), f.name.clone(), f.obj));
        }
    }
    out
}

/// What focus and click handling asks of a form's scripts, from one build of its live form: the activities each object
/// has scripts for, and a static form's fields' SOM paths by field object ([`static_fields`]). Kept per edit generation
/// ([`crate::Document::xfa_script_index`]), so moving the focus doesn't rebuild the form.
#[derive(Default)]
pub(crate) struct ScriptIndex {
    events: HashSet<(String, String)>,
    statics: HashMap<pdfcraft_cos::ObjRef, String>,
}

impl ScriptIndex {
    /// Does the live form give SOM path `som` an `activity` script?
    pub(crate) fn has_event(&self, som: &str, activity: &str) -> bool {
        self.events.contains(&(som.to_string(), activity.to_string()))
    }

    /// The SOM path a static form's field `field` stands for, which its widgets' focus scripts run under: a radio
    /// group's buttons share the group's. `None` on a laid-out form.
    pub(crate) fn static_som(&self, field: &pdfcraft_forms::Field) -> Option<String> {
        self.statics.get(&field.obj).cloned()
    }
}

/// [`ScriptIndex`] of `doc`, built as the runner builds its live form, so the paths are the ones its scripts run under
/// (page-master copies have a SOM path of their own on each page, `master[1]…`).
pub(crate) fn script_index(doc: &pdfcraft_cos::Document, tpl: &Template) -> ScriptIndex {
    #[cfg(test)]
    crate::test_hooks::record_script_index();
    let uses = pdfcraft_xfa::page_area_uses(doc, tpl);
    let live = pdfcraft_xfa::form_tree_paged(tpl, pdfcraft_xfa::data_of(doc).as_ref(), &pdfcraft_xfa::overrides(doc), &uses);
    // a node under an inactive container takes no events
    let events = live.events.iter().filter(|e| has_active_node(&live.root, &e.som, 0)).map(|e| (e.som.clone(), e.activity.clone())).collect();
    let statics = if is_static(doc) { static_fields(doc, tpl, &live).into_iter().map(|(som, _, obj)| (obj, som)).collect() } else { HashMap::new() };
    ScriptIndex { events, statics }
}

/// The SOM path a static form's field `field` stands for (see [`static_fields`]).
#[cfg(test)]
fn static_som(doc: &pdfcraft_cos::Document, tpl: &Template, field: &pdfcraft_forms::Field) -> Option<String> {
    script_index(doc, tpl).static_som(field)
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

/// The SOM path of a generated field whose template has a click script.
pub(crate) fn clickable_som(doc: &pdfcraft_cos::Document, index: &ScriptIndex, field: &pdfcraft_forms::Field) -> Option<String> {
    scripted_som(doc, index, field, "click")
}

/// The SOM path of a generated field whose template has an `activity` script.
pub(crate) fn scripted_som(doc: &pdfcraft_cos::Document, index: &ScriptIndex, field: &pdfcraft_forms::Field, activity: &str) -> Option<String> {
    // The field's own SOM path: each page-master copy has one of its own (`master[1]…`); a static form's field is named
    // by its template's.
    let object = doc.get(field.obj);
    let marked = object.as_dict().and_then(|d| d.get(pdfcraft_xfa::SOM_KEY)).map(|s| doc.resolve(s)).and_then(|s| s.as_string().map(|s| s.to_text()));
    let som = match marked {
        Some(som) => som,
        None => index.static_som(field)?,
    };
    index.has_event(&som, activity).then_some(som)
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

    /// Designer numbers a field inside each unnamed subform, SOM across them: beside a field of the same name in an unnamed
    /// subform, a field named `x[0]` is the live `x[1]`. Such names go by order, as Designer lists the fields.
    #[test]
    fn a_static_field_beside_an_unnamed_subform_is_matched_in_order() {
        let doc = pdfcraft_cos::Document::open(Arc::new(pdfcraft_xfa::fixtures::static_mixed_shell())).expect("opens");
        let tpl = pdfcraft_xfa::template_of(&doc).expect("a template");
        // the live paths of the two `x`, in document order (the same path until unnamed subforms number across)
        let live = pdfcraft_xfa::form_tree(&tpl, None, &Default::default());
        fn walk(n: &FormNode, out: &mut Vec<String>) {
            if n.kind == Some(NodeKind::Field) {
                out.push(n.som.clone());
            }
            n.children.iter().for_each(|c| walk(c, out));
        }
        let mut xs = Vec::new();
        walk(&live.root, &mut xs);
        let som_of = |name: &str| {
            let f = pdfcraft_forms::fields(&doc).into_iter().find(|f| f.name == name).expect("the field");
            static_som(&doc, &tpl, &f)
        };
        assert_eq!(som_of("form1[0].page1[0].#subform[0].x[0]").as_ref(), xs.first());
        assert_eq!(som_of("form1[0].page1[0].x[0]").as_ref(), xs.get(1));
    }

    /// A static form's field whose name has no unnamed step is the live object of its indices, whatever order the
    /// AcroForm lists the fields in, and when only a later instance has a field.
    #[test]
    fn a_static_fields_indices_pick_its_instance() {
        for rows in [&[0, 1][..], &[1, 0], &[1]] {
            let doc = pdfcraft_cos::Document::open(Arc::new(pdfcraft_xfa::fixtures::static_rows_shell(rows))).expect("opens");
            let tpl = pdfcraft_xfa::template_of(&doc).expect("a template");
            for f in pdfcraft_forms::fields(&doc) {
                assert_eq!(static_som(&doc, &tpl, &f).as_deref(), Some(f.name.as_str()), "{rows:?}");
            }
        }
    }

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

    /// Verify that a shared layout name cannot cause a data-binding index to redirect pending focus.
    #[test]
    fn focus_shift_uses_the_som_index_when_data_binding_omits_the_segment() {
        let (tpl, _) = pdfcraft_xfa::parse(
            r#"<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/">
                <subform name="form"><area name="row"/><subform name="row"><occur min="1" max="4"/></subform></subform>
            </template>"#,
        )
        .unwrap();
        let removed = "form[0].row[1]";
        assert_eq!(split_instance(&tpl, removed).unwrap().3, 0);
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

    /// A live form node whose property tree is told apart by an attribute.
    fn marked(mark: &str) -> FormNode {
        FormNode { props: Arc::new(Props { attrs: vec![("mark".into(), mark.into())], elements: Vec::new() }), ..Default::default() }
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
        let other = Arc::new(Props { attrs: vec![("mark".into(), "other".into())], elements: Vec::new() });
        let gone = Arc::new(Props { attrs: vec![("mark".into(), "gone".into())], elements: Vec::new() });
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

    /// A field's click script reads its own and other objects' properties through a laid-out
    /// dynamic form: template values, the spec's defaults, and a write read back, which changes
    /// nothing on the form.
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
        let fields =
            |s: &crate::Session| s.get(id).unwrap().form.iter().map(|f| (f.name.clone(), f.value.clone(), f.read_only())).collect::<Vec<_>>();
        let before = fields(&s);
        let out = s.run_javascript(id, "", Some("hello")).unwrap();
        assert!(out.error.is_none(), "{out:?}");
        assert_eq!(
            out.alerts,
            [pdfcraft_js::Message::plain("button|200,200,255|visible|numericEdit|Quantity must be 100 or less|error|-1|checkButton|true|false")]
        );
        assert!(s.take_js_output(id).errors.is_empty());
        assert_eq!(fields(&s), before, "a property write changes nothing yet");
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
}
