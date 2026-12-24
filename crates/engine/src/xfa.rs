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

/// The focus a script asked for.
struct FocusRequest {
    /// Its place in the event's requests.
    at: usize,
    /// The object, as the rows are now. `None`: it was removed.
    som: Option<String>,
    /// The object, as the rows were when last written. `None`: a script named it by its place after
    /// rows were added or removed and not written yet, so it can't be told which it is without that.
    written: Option<String>,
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
    /// Bytes of packet one write of `pending` may read in all (a test sets fewer).
    merge_work: usize,
    pending_removals: Vec<(pdfcraft_xfa::DataPath, String)>,
    /// Field values to write, by name (the last wins).
    field_changes: std::collections::BTreeMap<String, Vec<String>>,
    by_som: Option<HashMap<String, String>>,
    objects_by_som: HashMap<String, pdfcraft_cos::ObjRef>,
    focus_requests: Vec<FocusRequest>,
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
    /// `changes` when they were last written ([`Self::flush`]).
    written: Changes,
    /// The document as it was before a reset since then: a reset writes the fields at once.
    before_reset: Option<pdfcraft_cos::Document>,
    /// How often the data took none of the changes ([`Self::refuse_changes`]).
    refusals: usize,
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
        let ov = pdfcraft_xfa::overrides(doc);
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
            pending: Vec::new(),
            merge_work: pdfcraft_xfa::MAX_MERGE_WORK,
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
            written: Changes::default(),
            before_reset: None,
            refusals: 0,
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
    /// overrides. When the data can't take all of it, none of it is kept
    /// ([`Self::refuse_changes`]).
    fn flush(&mut self) -> Result<(), String> {
        let mut wrote = false;
        if !self.pending.is_empty() {
            let ops = std::mem::take(&mut self.pending);
            let r = pdfcraft_xfa::write_data_ops_within(self.doc, &ops, self.run.datasets, self.merge_work).map_err(|e| e.to_string())?;
            if r.over_budget {
                self.console(r.warnings);
                return self.refuse_changes();
            }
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
        self.written = self.changes;
        self.before_reset = None;
        for f in &mut self.focus_requests {
            f.written.clone_from(&f.som);
        }
        Ok(())
    }

    /// The data took none of what the scripts changed since the last write: the values and the
    /// presence and access they set go too, as they were made for the rows of the changed data
    /// (after a removal, `row[0]` is the next row), and the form is again what the document holds.
    /// So do the resets, and the focus goes where it was asked for before the removals.
    /// The changes are not kept for a later write: the next one would need the same work again.
    /// What the script that ran into it still has to do is for those rows too: the caller drops it.
    fn refuse_changes(&mut self) -> Result<(), String> {
        self.refusals += 1;
        self.pending_removals.clear();
        self.field_changes.clear();
        if let Some(before) = self.before_reset.take() {
            *self.doc = before;
        }
        self.fields = None;
        for f in &mut self.focus_requests {
            f.som.clone_from(&f.written);
        }
        if std::mem::take(&mut self.ov_dirty) {
            self.ov = pdfcraft_xfa::overrides(self.doc);
        }
        self.data = pdfcraft_xfa::data_of(self.doc);
        self.invalidate();
        self.changes = self.written;
        self.error("The form's scripts changed more of its data than can be written at once; these changes were not kept".into());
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
            if self.before_reset.is_none() {
                self.before_reset = Some(self.doc.clone());
            }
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

    /// Apply what a script of `ev` did, up to a write the data refuses. Returns whether the form has
    /// to be laid out again.
    fn apply_effects(&mut self, ev: &ScriptEvent, effects: &[XfaEffect]) -> Result<bool, String> {
        let mut relayout = false;
        let refusals = self.refusals;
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
                            for f in &mut self.focus_requests {
                                shift_som_after_removal(&mut f.som, prefix, removed);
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
                        // The rest of the script counts on the rows as the refused changes left them.
                        if self.refusals != refusals {
                            break;
                        }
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
                    let written = (self.changes.rows == self.written.rows).then(|| som.clone());
                    self.focus_requests.push(FocusRequest { at: self.run.out.requests.len(), som: Some(som.clone()), written });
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
        let mut o = self.session().run(script);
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
        let refusals = self.refusals;
        if self.apply_effects(ev, &o.effects)? {
            if self.defer_relayout {
                self.relayout_owed = true;
            } else {
                self.relayout()?;
            }
        }
        // What it returned (a calculation's result, a validation's verdict) goes with the changes
        // it made: it was worked out from them.
        if self.refusals != refusals {
            o.result = None;
            o.result_bool = None;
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
            for FocusRequest { at: index, som, .. } in self.focus_requests.into_iter().rev() {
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
    let live = pdfcraft_xfa::form_tree_paged(tpl, pdfcraft_xfa::data_of(doc).as_ref(), &pdfcraft_xfa::overrides(doc), &uses);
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
    let live = pdfcraft_xfa::form_tree_paged(tpl, pdfcraft_xfa::data_of(doc).as_ref(), &pdfcraft_xfa::overrides(doc), &uses);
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

    /// What the scripts changed is written whole or not at all: past the work one write of the data
    /// may take, the rows, the values (of fields without a widget too) and the visibility all stay
    /// as they were, and the event says so instead of counting them as changed.
    #[test]
    fn changes_past_the_data_write_budget_are_refused_together_and_reported() {
        let clear = r#"table._row.removeInstance(0); table._row.removeInstance(0); details.note.rawValue = "gone"; qty.rawValue = 7; more.presence = "hidden";"#;
        let xdp = pdfcraft_xfa::fixtures::scripted_template()
            .replace("if (table._row.count > 1) { table._row.removeInstance(table._row.count - 1); }", clear)
            .replace(
                "</template>",
                r#"</template><xfa:datasets xmlns:xfa="http://www.xfa.org/schema/xfa-data/1.0/"><xfa:data><form><page1><qty>3</qty><details><note>kept</note></details><table><row><item>a</item></row><row><item>b</item></row><row><item>c</item></row></table></page1></form></xfa:data></xfa:datasets>"#,
            );
        let mut laid_out = pdfcraft_cos::Document::open(Arc::new(pdfcraft_xfa::fixtures::shell(&xdp))).unwrap();
        crate::xfa_layout(&mut laid_out).unwrap();
        let tpl = pdfcraft_xfa::template_of(&laid_out).unwrap();
        let qty = |doc: &pdfcraft_cos::Document| pdfcraft_forms::fields(doc).into_iter().find(|f| f.name.contains("qty")).unwrap().value;
        // What a click leaves: the document, the event's errors, what it counts as changed and the
        // rows it reports removed.
        let click = |merge_work: Option<usize>| {
            let mut doc = laid_out.clone();
            let (mut out, mut gone) = (JsOutput::default(), Vec::new());
            let mut run = XfaRun {
                page_count: 1,
                out: &mut out,
                datasets: None,
                ran_away: false,
                highlight: false,
                time_scale: 10,
                answers: Default::default(),
                relaid: false,
                instances_removed: &mut gone,
            };
            let mut r = Runner::new(&mut doc, &tpl, &mut run, EVENT_BUDGET_MS);
            r.merge_work = merge_work.unwrap_or(r.merge_work);
            let events = r.events_of("form[0].page1[0].removeRow[0]", "click");
            assert_eq!(events.len(), 1);
            for ev in &events {
                r.run(ev, "").unwrap();
            }
            let changes = r.finish().unwrap();
            (doc, out.errors, changes, gone)
        };
        let text =
            |doc: &pdfcraft_cos::Document, som: &str| pdfcraft_xfa::data_of(doc).unwrap().text_at(&pdfcraft_xfa::som_to_path(som)).map(str::to_owned);

        let (doc, errors, changes, gone) = click(None);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(gone.len(), 2);
        assert!(!changes.is_empty());
        assert_eq!(text(&doc, "form[0].page1[0].table[0].row[0].item[0]").as_deref(), Some("c"));
        assert_eq!(text(&doc, "form[0].page1[0].details[0].note[0]").as_deref(), Some("gone"));
        assert_eq!(qty(&doc), ["7"]);

        // Room for the first removal only.
        let packets = pdfcraft_xfa::read_packets(&laid_out).unwrap().unwrap().xdp.len();
        let (doc, errors, changes, gone) = click(Some(packets * 3 / 2));
        assert_eq!(pdfcraft_xfa::data_of(&doc), pdfcraft_xfa::data_of(&laid_out), "the data is as it was");
        assert_eq!(qty(&doc), qty(&laid_out), "a field shows the value the data holds");
        assert_eq!(pdfcraft_xfa::overrides(&doc).presence, pdfcraft_xfa::overrides(&laid_out).presence);
        assert!(gone.is_empty(), "no row was removed: {gone:?}");
        assert!(changes.is_empty(), "{changes:?}");
        assert!(errors.iter().any(|e| e.contains("not kept")), "{errors:?}");
    }

    fn test_run<'a>(out: &'a mut JsOutput, instances_removed: &'a mut Vec<String>) -> XfaRun<'a> {
        XfaRun {
            page_count: 1,
            out,
            datasets: None,
            ran_away: false,
            highlight: false,
            time_scale: 10,
            answers: Default::default(),
            relaid: false,
            instances_removed,
        }
    }

    /// A laid out form of three rows (items a, b and c) whose Remove row button runs `script`.
    fn laid_out_rows(script: &str) -> pdfcraft_cos::Document {
        laid_out_rows_with(script, "", "")
    }

    /// [`laid_out_rows`], with `from` in the template replaced by `to`.
    fn laid_out_rows_with(script: &str, from: &str, to: &str) -> pdfcraft_cos::Document {
        let template = pdfcraft_xfa::fixtures::scripted_template();
        assert!(template.contains(from));
        let xdp = if from.is_empty() { template } else { template.replace(from, to) }
            .replace("if (table._row.count > 1) { table._row.removeInstance(table._row.count - 1); }", script)
            .replace(
                "</template>",
                r#"</template><xfa:datasets xmlns:xfa="http://www.xfa.org/schema/xfa-data/1.0/"><xfa:data><form><page1><qty>3</qty><price>4</price><table><row><item>a</item><amount>1</amount></row><row><item>b</item><amount>2</amount></row><row><item>c</item><amount>3</amount></row></table></page1></form></xfa:data></xfa:datasets>"#,
            );
        let mut doc = pdfcraft_cos::Document::open(Arc::new(pdfcraft_xfa::fixtures::shell(&xdp))).unwrap();
        crate::xfa_layout(&mut doc).unwrap();
        doc
    }

    /// What the click script `script` leaves on the form of [`laid_out_rows`], first as it is and then where no write of its data that removes a row is taken: the
    /// form before the click, the document after it and the click's output.
    fn click_refused(script: &str) -> [(pdfcraft_cos::Document, pdfcraft_cos::Document, JsOutput); 2] {
        let before = laid_out_rows(script);
        let tpl = pdfcraft_xfa::template_of(&before).unwrap();
        // One pass over the packet: enough for values alone, not for a removal with anything else.
        let one_pass = pdfcraft_xfa::read_packets(&before).unwrap().unwrap().xdp.len() * 3 / 2;
        [pdfcraft_xfa::MAX_MERGE_WORK, one_pass].map(|merge_work| {
            let mut doc = before.clone();
            let (mut out, mut gone) = (JsOutput::default(), Vec::new());
            let mut run = test_run(&mut out, &mut gone);
            let mut r = Runner::new(&mut doc, &tpl, &mut run, EVENT_BUDGET_MS);
            r.merge_work = merge_work;
            for ev in r.events_of("form[0].page1[0].removeRow[0]", "click") {
                r.run(&ev, "").unwrap();
            }
            r.finish().unwrap();
            (before.clone(), doc, out)
        })
    }

    fn data_at(doc: &pdfcraft_cos::Document, som: &str) -> Option<String> {
        pdfcraft_xfa::data_of(doc).unwrap().text_at(&pdfcraft_xfa::som_to_path(som)).map(str::to_owned)
    }

    /// A script counts rows as its removals left them, so once those are refused the rest of what
    /// it did is for other rows: none of it is applied.
    #[test]
    fn a_script_whose_removals_were_refused_changes_no_other_row() {
        let script = r#"table._row.removeInstance(0); table._row.removeInstance(0); xfa.host.resetData("form[0].page1[0].price[0]"); table.row.amount.rawValue = 9;"#;
        let [(_, kept, out), (before, refused, refused_out)] = click_refused(script);
        assert!(out.errors.is_empty(), "{:?}", out.errors);
        let first = |doc: &pdfcraft_cos::Document, name: &str| data_at(doc, &format!("form[0].page1[0].table[0].row[0].{name}[0]"));
        assert_eq!((first(&kept, "item").as_deref(), first(&kept, "amount").as_deref()), (Some("c"), Some("9")), "the script means row c");
        assert!(refused_out.errors.iter().any(|e| e.contains("not kept")), "{:?}", refused_out.errors);
        assert_eq!(pdfcraft_xfa::data_of(&refused), pdfcraft_xfa::data_of(&before), "row a does not take row c's amount");
    }

    /// The focus goes to the row the script named, whether the rows it removed before it are gone or
    /// still there; a row it named by its place after a refused removal gets none.
    #[test]
    fn focus_asked_for_around_a_refused_removal_reaches_no_other_row() {
        let focused = |doc: &pdfcraft_cos::Document, out: &JsOutput| {
            out.requests.iter().find_map(|r| match r {
                Request::FocusField { name, .. } => {
                    let som = pdfcraft_xfa::fields_by_som(doc).into_iter().find_map(|(som, n)| (n == *name).then_some(som)).unwrap();
                    data_at(doc, &som)
                }
                _ => None,
            })
        };
        let remove = "table._row.removeInstance(0); table._row.removeInstance(0);";
        let last = r#"xfa.host.setFocus("form[0].page1[0].table[0].row[2].item[0]");"#;
        let [(_, kept, out), (_, refused, refused_out)] = click_refused(&format!("{last} {remove}"));
        assert_eq!(focused(&kept, &out).as_deref(), Some("c"));
        assert_eq!(focused(&refused, &refused_out).as_deref(), Some("c"));

        let first = r#"xfa.host.setFocus("form[0].page1[0].table[0].row[0].item[0]");"#;
        let [(_, kept, out), (_, refused, refused_out)] = click_refused(&format!("{remove} {first}"));
        assert_eq!(focused(&kept, &out).as_deref(), Some("c"));
        assert_eq!(focused(&refused, &refused_out), None, "row a is not the row the script meant");
    }

    /// A calculation's result is worked out from the rows its script left: it goes when they do.
    #[test]
    fn a_calculation_whose_removals_were_refused_gives_no_result() {
        let sum = "for (var i = 0; i &lt; rows.length; i++) { t += (rows.item(i).amount.rawValue || 0); } t";
        let laid_out = laid_out_rows_with("", sum, "table._row.removeInstance(0); table._row.removeInstance(0); rows = null; 3");
        let tpl = pdfcraft_xfa::template_of(&laid_out).unwrap();
        let grand = "form[0].page1[0].grand[0]";
        for merge_work in [pdfcraft_xfa::MAX_MERGE_WORK, pdfcraft_xfa::read_packets(&laid_out).unwrap().unwrap().xdp.len() * 3 / 2] {
            let mut doc = laid_out.clone();
            let (mut out, mut gone) = (JsOutput::default(), Vec::new());
            let mut run = test_run(&mut out, &mut gone);
            let mut r = Runner::new(&mut doc, &tpl, &mut run, EVENT_BUDGET_MS);
            r.merge_work = merge_work;
            r.calculates().unwrap();
            r.finish().unwrap();
            let refused = out.errors.iter().any(|e| e.contains("not kept"));
            assert_eq!(refused, merge_work != pdfcraft_xfa::MAX_MERGE_WORK, "{:?}", out.errors);
            assert_eq!(data_at(&doc, grand).as_deref() == Some("3"), !refused, "{:?}", data_at(&doc, grand));
        }
    }

    /// A row the refused changes added goes with them, and so does a focus asked for in it: another
    /// row added in its place later in the event doesn't get it.
    #[test]
    fn focus_asked_for_in_a_refused_new_row_goes_to_no_later_row() {
        let laid_out = laid_out_rows(
            r#"table._row.addInstance(1); xfa.host.setFocus("form[0].page1[0].table[0].row[3].item[0]"); table._row.removeInstance(0);"#,
        );
        let tpl = pdfcraft_xfa::template_of(&laid_out).unwrap();
        let mut doc = laid_out.clone();
        let (mut out, mut gone) = (JsOutput::default(), Vec::new());
        let mut run = test_run(&mut out, &mut gone);
        let mut r = Runner::new(&mut doc, &tpl, &mut run, EVENT_BUDGET_MS);
        for (button, room) in [("removeRow", 0), ("addRow", r.merge_work)] {
            r.merge_work = room;
            for ev in r.events_of(&format!("form[0].page1[0].{button}[0]"), "click") {
                r.run(&ev, "").unwrap();
            }
        }
        r.finish().unwrap();
        assert!(out.errors.iter().any(|e| e.contains("not kept")), "{:?}", out.errors);
        let last = "form[0].page1[0].table[0].row[3].item[0]";
        assert!(pdfcraft_xfa::fields_by_som(&doc).contains_key(last), "the later row is there");
        assert!(!out.requests.iter().any(|r| matches!(r, Request::FocusField { .. })), "{:?}", out.requests);
    }

    /// `resetData` writes the fields at once: a refusal later in the event puts them back.
    #[test]
    fn a_refused_write_takes_back_the_reset_before_it() {
        let price = |doc: &pdfcraft_cos::Document| pdfcraft_forms::fields(doc).into_iter().find(|f| f.name.contains("price")).unwrap().value;
        let laid_out = laid_out_rows("");
        let tpl = pdfcraft_xfa::template_of(&laid_out).unwrap();
        for merge_work in [pdfcraft_xfa::MAX_MERGE_WORK, 0] {
            let mut doc = laid_out.clone();
            let (mut out, mut gone) = (JsOutput::default(), Vec::new());
            let mut run = test_run(&mut out, &mut gone);
            let mut r = Runner::new(&mut doc, &tpl, &mut run, EVENT_BUDGET_MS);
            r.merge_work = merge_work;
            r.reset(&["form[0].page1[0].price[0]".to_string()]).unwrap();
            r.finish().unwrap();
            let refused = out.errors.iter().any(|e| e.contains("not kept"));
            assert_eq!(refused, merge_work == 0, "{:?}", out.errors);
            assert_eq!(price(&doc) == price(&laid_out), refused, "the field shows {:?}", price(&doc));
            assert_eq!(pdfcraft_xfa::data_of(&doc) == pdfcraft_xfa::data_of(&laid_out), refused);
        }
    }

    /// The reset is taken back exactly, also where the field held what typing could not put there: a
    /// text longer than it takes, or the second of two options with one export value.
    #[test]
    fn a_reset_is_taken_back_to_what_the_field_held() {
        use pdfcraft_cos::{Object, PdfString};
        let text = |t: &str| Object::String(PdfString::literal(t.as_bytes().to_vec()));
        let option = |export: &str, shown: &str| Object::Array(vec![text(export), text(shown)]);
        let long = vec![("MaxLen", Object::Int(1)), ("V", text("too long"))];
        let second = vec![
            ("FT", Object::name("Ch")),
            ("Ff", Object::Int(1 << 17)),
            ("Opt", Object::Array(vec![option("x", "A"), option("x", "B"), option("5", "C")])),
            ("V", text("x")),
            ("I", Object::Array(vec![Object::Int(1)])),
        ];
        for keys in [long, second] {
            let mut before = laid_out_rows("");
            let tpl = pdfcraft_xfa::template_of(&before).unwrap();
            let price = |doc: &pdfcraft_cos::Document| pdfcraft_forms::fields(doc).into_iter().find(|f| f.name.contains("price")).unwrap();
            let obj = price(&before).obj;
            before
                .update_dict(obj, |d| {
                    for (k, v) in keys {
                        d.set(k.as_bytes().to_vec(), v);
                    }
                })
                .unwrap();
            let mut doc = before.clone();
            let (mut out, mut gone) = (JsOutput::default(), Vec::new());
            let mut run = test_run(&mut out, &mut gone);
            let mut r = Runner::new(&mut doc, &tpl, &mut run, EVENT_BUDGET_MS);
            r.merge_work = 0;
            r.reset(&["form[0].page1[0].price[0]".to_string()]).unwrap();
            assert_ne!(price(r.doc).value, price(&before).value, "the reset wrote the field");
            assert_eq!(r.finish().map(|c| c.is_empty()), Ok(true));
            assert!(out.errors.iter().any(|e| e.contains("not kept")), "{:?}", out.errors);
            assert_eq!(doc.get(obj), before.get(obj));
        }
    }

    /// A script's verdict on a value goes with the rows it was worked out from.
    #[test]
    fn a_script_whose_removals_were_refused_gives_no_verdict() {
        let laid_out = laid_out_rows("table._row.removeInstance(0); table._row.removeInstance(0); false");
        let tpl = pdfcraft_xfa::template_of(&laid_out).unwrap();
        for (merge_work, verdict) in [(pdfcraft_xfa::MAX_MERGE_WORK, Some(false)), (0, None)] {
            let mut doc = laid_out.clone();
            let (mut out, mut gone) = (JsOutput::default(), Vec::new());
            let mut run = test_run(&mut out, &mut gone);
            let mut r = Runner::new(&mut doc, &tpl, &mut run, EVENT_BUDGET_MS);
            r.merge_work = merge_work;
            let ev = r.events_of("form[0].page1[0].removeRow[0]", "click").remove(0);
            assert_eq!(r.run(&ev, "").unwrap().unwrap().result_bool, verdict);
        }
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
