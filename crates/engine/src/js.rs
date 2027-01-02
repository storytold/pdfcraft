//! Acrobat JavaScript in documents: field scripts run during form edits ([`JsRunner`], wired
//! into `forms` through its [`pdfcraft_forms::Scripts`] hook), and button actions and console
//! input run on request ([`Session::run_javascript`]). What scripts ask of the viewer (alerts,
//! printing, navigation, links) is kept for the front end in [`JsOutput`].
//!
//! Preferences ▸ JavaScript ▸ Use JavaScript is [`Session::set_javascript`]; with it
//! off, scripts don't run and AF calls keep working natively.

use pdfcraft_forms::{Field, FieldChange, FieldEvent, FieldKind, FieldProps, ScriptResult, Scripts};
pub use pdfcraft_js::{Limits, Message, MessageButtons, MessageIcon, Outcome, Panel, Request};

use crate::{DocId, Edit, EditError, Session};

/// At most this many pages a script adds or shows from templates in one run: each one copies
/// the document, so a script looping over `spawn` must not hold the app on a large file (#1429).
const MAX_TEMPLATE_PAGES: usize = 100;

/// Whether a script run for `target` may add or show pages from templates (#1429): only a push
/// button's may, as for field scripts (`JsOutput`), and a document-level script with no target;
/// a target naming another field is refused that (CodeRabbit on #5332).
fn may_change_pages(target: Option<&str>, fields: &[pdfcraft_forms::Field]) -> bool {
    target.is_none_or(|t| fields.iter().any(|f| f.name == t && f.kind == pdfcraft_forms::FieldKind::PushButton))
}

/// Reset writeback does two full passes (preview and commit); reject amplification before either.
const MAX_SCRIPT_RESETS: usize = pdfcraft_js::MAX_RESET_CALLS;
const MAX_SCRIPT_RESET_SELECTORS: usize = 4096;
const MAX_SCRIPT_RESET_WORK: usize = 1 << 24;

/// Bound request count, selector storage/scans and estimated form/calculation visits before cloning a PDF.
fn validate_reset_work(fields: &[Field], states: &[pdfcraft_js::FieldState], requests: &[Request]) -> Result<(), EditError> {
    let invalid = || EditError::Invalid("script reset work limit exceeded; use fewer reset calls or combine field selections".into());
    let (mut resets, mut selectors, mut bytes) = (0usize, 0usize, 0usize);
    for request in requests {
        if let Request::Reset(names) = request {
            resets = resets.saturating_add(1);
            selectors = selectors.saturating_add(names.len());
            if resets > MAX_SCRIPT_RESETS || selectors > MAX_SCRIPT_RESET_SELECTORS {
                return Err(invalid());
            }
            bytes = names.iter().fold(bytes, |n, name| n.saturating_add(name.len()));
        }
    }
    if resets == 0 {
        return Ok(());
    }
    let count = fields.len().max(states.len());
    let (mut calculations, mut references, mut source_bytes) = (0usize, 0usize, 0usize);
    for field in fields {
        use pdfcraft_forms::af::Calculate;
        if field.actions.calculate != Calculate::None || field.actions.scripts.calculate.is_some() {
            calculations = calculations.saturating_add(1);
        }
        references = references.saturating_add(match &field.actions.calculate {
            Calculate::Simple { fields, .. } => fields.len(),
            Calculate::Notation(source) | Calculate::Custom(source) => source.len(),
            Calculate::None => 0,
        });
        source_bytes = source_bytes.saturating_add(field.actions.scripts.calculate.as_ref().map_or(0, String::len));
    }
    let name_bytes =
        fields.iter().fold(0usize, |n, f| n.saturating_add(f.name.len())).max(states.iter().fold(0usize, |n, f| n.saturating_add(f.name.len())));
    let widgets = fields.iter().fold(0usize, |n, f| n.saturating_add(f.widgets.len()));
    let per_pass = count
        .saturating_mul(1usize.saturating_add(calculations).saturating_add(references))
        .saturating_add(source_bytes)
        .saturating_add(name_bytes)
        .saturating_add(widgets);
    // Bound the expansion scan before doing it, then charge only the actual selections
    // for the forms layer's membership and validation scans in both reset passes.
    let comparisons = count.saturating_mul(selectors).saturating_add(count.saturating_mul(bytes));
    let mut work = resets.saturating_mul(per_pass).saturating_add(comparisons).saturating_add(bytes);
    if work > MAX_SCRIPT_RESET_WORK / 2 {
        return Err(invalid());
    }
    for request in requests {
        let Request::Reset(names) = request else { continue };
        if names.is_empty() {
            continue;
        }
        for field in states.iter().filter(|f| reset_name_matches(&f.name, names)) {
            work = work.saturating_add(count.saturating_mul(field.name.len().saturating_add(1)).saturating_mul(2));
            if work > MAX_SCRIPT_RESET_WORK / 2 {
                return Err(invalid());
            }
        }
    }
    Ok(())
}

/// Match an exact reset selector or one of its dotted descendants.
fn reset_name_matches(name: &str, selectors: &[String]) -> bool {
    selectors.iter().any(|selector| name == selector || name.strip_prefix(selector).is_some_and(|rest| rest.starts_with('.')))
}

/// A field gaining or losing focus ([`Session::field_focus`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldFocus {
    /// The field gained focus: its `enter` scripts run.
    Enter,
    /// The field lost focus: its `exit` scripts run.
    Exit,
}

/// What scripts produced for the viewer since it last looked.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct JsOutput {
    /// The messages scripts showed, in order, with their titles, icons and buttons.
    pub alerts: Vec<Message>,
    pub console: Vec<String>,
    pub requests: Vec<Request>,
    /// Script errors (as Acrobat's console shows them).
    pub errors: Vec<String>,
    /// Which of `errors` are document scripts' (#3940), told apart by where they came from and
    /// not by their text, which a field script's error can share: each is reported once, however
    /// often the document scripts run again.
    pub doc_errors: Vec<String>,
}

/// Console lines one output keeps, from every script an edit runs together (a form's
/// calculations, say): each run's own cap ([`pdfcraft_js::xfa::MAX_CONSOLE`]) would otherwise
/// be multiplied by the number of fields a document declares.
pub const MAX_CONSOLE_LINES: usize = 10_000;
/// Bytes of console text one output keeps, for the same reason.
pub const MAX_CONSOLE_BYTES: usize = 1 << 20;
/// Alerts one output keeps.
pub const MAX_ALERTS: usize = 1_000;

impl JsOutput {
    /// Whether scripts produced nothing: no alerts, console lines, requests or errors.
    pub fn is_empty(&self) -> bool {
        self.alerts.is_empty() && self.console.is_empty() && self.requests.is_empty() && self.errors.is_empty()
    }

    /// Adds `lines` to the console within [`MAX_CONSOLE_LINES`] and [`MAX_CONSOLE_BYTES`]; what
    /// is past them is left out, which one closing line says.
    fn say(&mut self, lines: impl IntoIterator<Item = String>) {
        let note = format!("more console lines were left out: the scripts printed more than {MAX_CONSOLE_LINES} lines or {MAX_CONSOLE_BYTES} bytes");
        // Once the notice is written the console is closed: nothing may follow it, and a later
        // rejection must not add a second copy.
        if self.console.last() == Some(&note) {
            return;
        }
        let mut bytes: usize = self.console.iter().map(String::len).sum();
        let mut dropped = false;
        for l in lines {
            if self.console.len() >= MAX_CONSOLE_LINES || bytes.saturating_add(l.len()) > MAX_CONSOLE_BYTES {
                dropped = true;
                break;
            }
            bytes += l.len();
            self.console.push(l);
        }
        if dropped && !self.console.iter().any(|l| l == &note) {
            self.console.push(note);
        }
    }

    /// Adds `alerts` within [`MAX_ALERTS`].
    fn alert(&mut self, alerts: impl IntoIterator<Item = Message>) {
        let room = MAX_ALERTS.saturating_sub(self.alerts.len());
        self.alerts.extend(alerts.into_iter().take(room));
    }

    /// Adds what a field's own script produced: its alerts, console lines, errors and requests,
    /// except a request to print, show a side panel, open Save As, or open or save an attached
    /// file, which is noted on the console and dropped.
    pub(crate) fn absorb(&mut self, o: &Outcome) {
        self.alert(o.alerts.iter().cloned());
        self.say(o.console.iter().cloned());
        // A field's own scripts (keystroke, format, validate, calculate) run unasked: only a
        // button's or the console's may print, show or hide a side panel, open Save As, or open
        // or save an attached file (#4088).
        // The warnings go through `say` like any other console line, so they count against the
        // line and byte caps instead of growing the console past them.
        let mut notes = Vec::new();
        for r in &o.requests {
            match r {
                Request::Print => notes
                    .push("Print requested by an automatic field script was ignored; use a button or the JavaScript console to print".to_string()),
                Request::ShowPanel(_) => notes.push("A field script asked to show a side panel; only a button may show a side panel".to_string()),
                Request::SaveAs => notes.push("A field script asked to save the document as a new file; only a button may open Save As".to_string()),
                Request::OpenAttachment { name, .. } => {
                    notes.push(format!("A field script asked to open the attached file {name}; only a button may open an attached file"))
                }
                Request::SpawnTemplate { .. } | Request::SetTemplateHidden { .. } => {
                    self.console.push("A field script asked to add or show a page from a template; only a button may change the pages".into())
                }
                Request::OpenDoc(path) => notes.push(format!(
                    "A field script asked to open the document {path}; only a button, a link or the console may open another document"
                )),
                r => self.requests.push(r.clone()),
            }
        }
        self.say(notes);
        self.errors.extend(o.error.iter().cloned());
        // The document scripts run before every field script, so a failing one would repeat
        // once per calculation; it is reported once.
        for e in &o.doc_errors {
            if !self.doc_errors.contains(e) {
                self.doc_errors.push(e.clone());
                self.errors.push(e.clone());
            }
        }
    }

    /// Notes on the console, and drops, what scripts that ran unasked as the document opened
    /// asked for that a person should choose: opening a link, submitting the form, printing,
    /// saving, opening an attached file or another document, adding or showing a page from a
    /// template, or showing a panel (and a reset left here: the opening applies the document
    /// scripts' own). Turning a page, zooming, moving the focus and turning field highlighting on
    /// or off stay; a beep is dropped without a note.
    fn drop_unasked_requests(&mut self) {
        let mut notes = Vec::new();
        self.requests.retain(|r| {
            let what = match r {
                // Dropped without a note, as a script run unasked before saving or printing.
                Request::Beep => return false,
                Request::GoToPage(_) | Request::Highlight(_) | Request::Zoom(_) | Request::Focus(_) | Request::FocusField { .. } => {
                    return true;
                }
                Request::LaunchUrl(u) => format!("open {u}"),
                Request::Submit(u) => format!("submit the form to {u}"),
                Request::Print => "print".into(),
                Request::SaveAs => "save the document as a new file".into(),
                Request::OpenAttachment { name, .. } => format!("open the attached file {name}"),
                Request::OpenDoc(path) => format!("open the document {path}"),
                Request::SpawnTemplate { .. } | Request::SetTemplateHidden { .. } => "add or show a page from a template".into(),
                Request::ShowPanel(_) => "show a side panel".into(),
                Request::Reset(_) => "reset fields".into(),
            };
            notes.push(format!("A document script asked to {what} as the document opened; only a button may do that"));
            false
        });
        self.say(notes);
    }

    /// Adds what other scripts produced, telling a document script's error once.
    pub fn append(&mut self, other: JsOutput) {
        self.alert(other.alerts);
        self.say(other.console);
        self.requests.extend(other.requests);
        // As in `absorb`: a document script's error, already reported, is not repeated; a field
        // script's errors are each their own, even one worded like a document script's.
        let mut docs = other.doc_errors;
        for e in other.errors {
            if let Some(k) = docs.iter().position(|d| *d == e) {
                docs.swap_remove(k);
                if self.doc_errors.contains(&e) {
                    continue;
                }
                self.doc_errors.push(e.clone());
            }
            self.errors.push(e);
        }
    }

    /// Takes out the alerts, console lines, requests and errors. The record of the document
    /// scripts' errors stays, so they are still reported once.
    fn set_aside(&mut self) -> JsOutput {
        JsOutput {
            alerts: std::mem::take(&mut self.alerts),
            console: std::mem::take(&mut self.console),
            requests: std::mem::take(&mut self.requests),
            errors: std::mem::take(&mut self.errors),
            doc_errors: Vec::new(),
        }
    }

    /// Puts back what [`JsOutput::set_aside`] took out and returns what was added since.
    fn put_back(&mut self, waiting: JsOutput) -> JsOutput {
        let own = self.set_aside();
        self.alerts = waiting.alerts;
        self.console = waiting.console;
        self.requests = waiting.requests;
        self.errors = waiting.errors;
        own
    }
}

impl Session {
    /// Runs `f` and returns its value with the script output `f` added to document `id`. The
    /// output limits count that output alone, and the output that was waiting stays for
    /// [`Session::take_js_output`]. When `f` fails, its output joins the waiting output.
    pub fn with_own_js_output<T, E>(&mut self, id: DocId, f: impl FnOnce(&mut Session) -> Result<T, E>) -> Result<(T, JsOutput), E> {
        let waiting = self.docs.iter_mut().find(|d| d.id == id).map(|d| d.js_output.set_aside());
        let result = f(self);
        let mut doc = self.docs.iter_mut().find(|d| d.id == id);
        let own = doc.as_mut().zip(waiting).map(|(d, w)| d.js_output.put_back(w)).unwrap_or_default();
        match result {
            Ok(value) => Ok((value, own)),
            Err(e) => {
                if let Some(d) = doc {
                    d.js_output.append(own);
                }
                Err(e)
            }
        }
    }
}

fn kind(k: FieldKind) -> pdfcraft_js::FieldType {
    use pdfcraft_js::FieldType as T;
    match k {
        FieldKind::Text => T::Text,
        FieldKind::CheckBox => T::CheckBox,
        FieldKind::Radio => T::RadioButton,
        FieldKind::PushButton => T::Button,
        FieldKind::Combo => T::ComboBox,
        FieldKind::List => T::ListBox,
        FieldKind::Signature => T::Signature,
    }
}

/// `field.display` from the first widget's annotation flags.
fn display(doc: &pdfcraft_cos::Document, f: &Field) -> i32 {
    let flags = f.widgets.first().and_then(|w| doc.get(w.obj).as_dict().and_then(|d| d.int(b"F"))).unwrap_or(4);
    if flags & 2 != 0 {
        pdfcraft_js::DISPLAY_HIDDEN
    } else if flags & 32 != 0 {
        pdfcraft_js::DISPLAY_NO_VIEW
    } else if flags & 4 == 0 {
        pdfcraft_js::DISPLAY_NO_PRINT
    } else {
        pdfcraft_js::DISPLAY_VISIBLE
    }
}

/// Document-local PDF field identity used by snapshots, tools and native hit tests.
pub fn field_object_id(object: pdfcraft_cos::ObjRef) -> u64 {
    (u64::from(object.num) << 16) | u64::from(object.generation)
}

/// Check that a supplied field identity belongs to the requested field name.
fn validate_script_target(target: Option<&str>, identity: Option<u64>, fields: &[Field]) -> Result<(), EditError> {
    if let Some(id) = identity
        && !fields.iter().any(|f| Some(f.name.as_str()) == target && field_object_id(f.obj) == id)
    {
        return Err(EditError::Invalid("script field identity does not match the named field in this document".into()));
    }
    Ok(())
}

/// Snapshot a current form field using page geometry already read once for this runner.
/// Values/appearances come from `doc` and `f`, never from the cached calculation plan.
pub fn field_state(doc: &pdfcraft_cos::Document, f: &Field, geometry: &pdfcraft_js::DocInfo) -> pdfcraft_js::FieldState {
    let mut s = pdfcraft_js::FieldState::new(f.name.clone(), kind(f.kind), f.value.clone());
    s.object_id = Some(field_object_id(f.obj));
    s.default = f.default.clone();
    s.default_known = pdfcraft_forms::default_value_known(doc, f);
    s.readonly = f.read_only();
    s.required = f.has(pdfcraft_forms::flags::REQUIRED);
    s.display = display(doc, f);
    let look = pdfcraft_forms::look(doc, f);
    s.text_color = Some(std::iter::once("RGB".to_string()).chain(look.text.map(|v| v.to_string())).collect());
    s.char_limit = f.max_len;
    s.options = match f.kind {
        FieldKind::CheckBox | FieldKind::Radio => f.widgets.iter().filter_map(|w| w.on_state.clone()).map(|o| (o.clone(), o)).collect(),
        _ => f.options.clone(),
    };
    s.caption = f.widgets.first().and_then(|w| w.caption.clone());
    s.caption_mixed = f.widgets.iter().any(|w| w.caption != s.caption);
    s.line_width = look.width;
    s.border_style = match look.style {
        pdfcraft_forms::BorderStyle::Solid => "solid",
        pdfcraft_forms::BorderStyle::Dashed => "dashed",
        pdfcraft_forms::BorderStyle::Beveled => "beveled",
        pdfcraft_forms::BorderStyle::Inset => "inset",
        pdfcraft_forms::BorderStyle::Underline => "underline",
    }
    .into();
    s.stroke_color = Some(
        look.border
            .map_or_else(|| std::sync::Arc::from(["T".into()]), |rgb| std::iter::once("RGB".into()).chain(rgb.map(|v| v.to_string())).collect()),
    );
    s.fill_color = Some(
        look.fill.map_or_else(|| std::sync::Arc::from(["T".into()]), |rgb| std::iter::once("RGB".into()).chain(rgb.map(|v| v.to_string())).collect()),
    );
    s.user_name = doc
        .get(f.obj)
        .as_dict()
        .and_then(|d| d.get(b"TU").map(|v| doc.resolve(v)))
        .and_then(|v| v.as_string().map(|v| v.to_text()))
        .unwrap_or_default();
    s.text_size =
        f.da.split_whitespace()
            .collect::<Vec<_>>()
            .windows(2)
            .find_map(|p| (p.get(1) == Some(&"Tf")).then(|| p.first()?.parse::<f64>().ok()).flatten())
            .unwrap_or(0.0);
    if let Some(w) = f.widgets.first() {
        let page = w.page.unwrap_or(0);
        s.page_rotation = geometry.page_rotations.get(page).copied().unwrap_or(0);
        s.page_crop = geometry.page_boxes.get(page).map_or([0.0; 4], |boxes| boxes[1]);
        s.rect = Some(pdfcraft_js::rotate_rect(w.rect, s.page_crop, s.page_rotation));
        s.icon = doc
            .get(w.obj)
            .as_dict()
            .and_then(|d| d.get(b"MK").map(|v| doc.resolve(v)))
            .and_then(|v| v.as_dict().and_then(|d| d.get(b"I")).and_then(pdfcraft_cos::Object::as_ref))
            .map(|r| ((r.num as u64) << 16) | r.generation as u64);
    }

    s.icon_mixed = f.widgets.iter().any(|w| {
        let icon = doc
            .get(w.obj)
            .as_dict()
            .and_then(|d| d.get(b"MK").map(|v| doc.resolve(v)))
            .and_then(|v| v.as_dict().and_then(|d| d.get(b"I")).and_then(pdfcraft_cos::Object::as_ref))
            .map(field_object_id);
        icon != s.icon
    });
    s
}

/// The changes a script made, against the fields as they were.
fn changes(
    before: &[pdfcraft_js::FieldState],
    after: &[pdfcraft_js::FieldState],
    formatted: &std::collections::BTreeSet<String>,
) -> Vec<FieldChange> {
    if after.is_empty() {
        return Vec::new();
    }
    // Outcomes contain only fields touched by the script. Index the original snapshot once,
    // keeping the first match as the old linear lookup did for malformed duplicate names.
    let mut by_name = std::collections::HashMap::with_capacity(before.len());
    for field in before {
        by_name.entry(field.name.as_str()).or_insert(field);
    }
    let by_id: std::collections::HashMap<_, _> = before.iter().filter_map(|f| f.object_id.map(|id| (id, f))).collect();
    let mut names = std::collections::HashSet::new();
    let duplicates: std::collections::HashSet<_> =
        before.iter().filter_map(|f| (!names.insert(f.name.as_str())).then_some(f.name.as_str())).collect();
    after
        .iter()
        .filter_map(|a| {
            let b = if let Some(id) = a.object_id { by_id.get(&id)? } else { by_name.get(a.name.as_str())? };
            let c = FieldChange {
                name: a.name.clone(),
                object: a
                    .object_id
                    .filter(|_| duplicates.contains(a.name.as_str()))
                    .map(|id| pdfcraft_cos::ObjRef::new((id >> 16) as u32, id as u16)),
                value: (a.value != b.value).then(|| a.value.clone()),
                formatted: a.value != b.value && formatted.contains(&a.name),
                read_only: (a.readonly != b.readonly).then_some(a.readonly),
                required: (a.required != b.required).then_some(a.required),
                display: (a.display != b.display).then_some(a.display),
                rect: (a.rect != b.rect).then(|| a.rect.map(|r| pdfcraft_js::unrotate_rect(r, b.page_crop, b.page_rotation))).flatten(),
                stroke_color: a.stroke_color.as_deref().filter(|_| a.stroke_color != b.stroke_color).map(<[_]>::to_vec),
                text_size: (a.text_size != b.text_size).then_some(a.text_size),
                line_width: (a.line_width != b.line_width).then_some(a.line_width),
                border_style: (a.border_style != b.border_style).then(|| a.border_style.clone()),
                user_name: (a.user_name != b.user_name).then(|| a.user_name.clone()),
                icon: (a.icon != b.icon || (a.icon_written && b.icon_mixed)).then_some(a.icon),
                text_color: a.text_color.as_deref().filter(|_| a.text_color != b.text_color).map(<[_]>::to_vec),
                fill_color: a.fill_color.as_deref().filter(|_| a.fill_color != b.fill_color).map(<[_]>::to_vec),
                caption: (a.caption != b.caption || (a.caption_written && b.caption_mixed)).then(|| a.caption.clone()).flatten(),
                options: (a.options != b.options).then(|| a.options.clone()),
                actions: a.actions.clone(),
                bound: false,
            };
            (c.value.is_some()
                || c.read_only.is_some()
                || c.required.is_some()
                || c.display.is_some()
                || c.caption.is_some()
                || c.text_color.is_some()
                || c.fill_color.is_some()
                || c.rect.is_some()
                || c.stroke_color.is_some()
                || c.text_size.is_some()
                || c.line_width.is_some()
                || c.border_style.is_some()
                || c.user_name.is_some()
                || c.icon.is_some()
                || c.options.is_some()
                || !c.actions.is_empty())
            .then_some(c)
        })
        .collect()
}

/// Runs field scripts with the document's object model and keeps what they print or ask for.
pub type Runtime = std::sync::Arc<std::sync::Mutex<pdfcraft_js::session::ScriptSession>>;

/// Invalidate pending results while retaining the document's native worker reservation.
pub(crate) fn replace_runtime(runtime: &mut Runtime) {
    let Ok(mut old) = runtime.lock() else { return };
    let next = old.fresh_realm();
    drop(old);
    *runtime = std::sync::Arc::new(std::sync::Mutex::new(next));
}

pub struct JsRunner {
    pub runtime: Runtime,
    pub doc: pdfcraft_js::DocInfo,
    pub doc_scripts: Vec<String>,
    pub output: JsOutput,
    pub(crate) refused: Option<String>,
    pub(crate) callbacks_touched_realm: bool,
    #[cfg(not(target_arch = "wasm32"))]
    callback_started: Option<std::time::Instant>,
    /// How long this runner's callbacks may run together, from the first one: 10 s for an edit,
    /// [`OPENING_TIME`] as the document opens.
    #[cfg(not(target_arch = "wasm32"))]
    callback_budget: std::time::Duration,
    /// Source/order cache for this edit only; each callback still snapshots current field values.
    calculations: Option<Vec<(usize, String)>>,
    // Cache at most 4,096 field identities in the current edit. Entries only survive value-only
    // callbacks. Appearance and structural edits clear them before the next snapshot.
    snapshot_fields: std::collections::HashMap<pdfcraft_cos::ObjRef, pdfcraft_js::FieldState>,
    // The last callback's snapshot. A calculation chain changes one or two values per callback,
    // so the next callback patches those entries instead of rebuilding every field.
    last_snapshot: Option<std::sync::Arc<Vec<pdfcraft_js::FieldState>>>,
}

impl JsRunner {
    pub(crate) fn invalidate_field_snapshots(&mut self) {
        self.snapshot_fields.clear();
        self.last_snapshot = None;
    }

    fn callback_fields(&mut self, doc: &pdfcraft_cos::Document, fields: &[Field]) -> std::sync::Arc<Vec<pdfcraft_js::FieldState>> {
        if let Some(snapshot) = self.last_snapshot.as_mut()
            && snapshot.len() == fields.len()
            && snapshot.iter().zip(fields).all(|(state, field)| state.object_id == Some(field_object_id(field.obj)))
        {
            let stale = |state: &pdfcraft_js::FieldState, field: &Field| {
                state.name != field.name
                    || state.value != field.value
                    || state.readonly != field.read_only()
                    || state.required != field.has(pdfcraft_forms::flags::REQUIRED)
            };
            if snapshot.iter().zip(fields).any(|(state, field)| stale(state, field)) {
                for (state, field) in std::sync::Arc::make_mut(snapshot).iter_mut().zip(fields) {
                    if stale(state, field) {
                        state.name.clone_from(&field.name);
                        state.value.clone_from(&field.value);
                        state.readonly = field.read_only();
                        state.required = field.has(pdfcraft_forms::flags::REQUIRED);
                    }
                }
            }
            if let Ok(mut runtime) = self.runtime.lock() {
                runtime.stamp_fields(snapshot);
            }
            return std::sync::Arc::clone(snapshot);
        }
        let states = fields
            .iter()
            .map(|field| {
                if self.snapshot_fields.len() >= 4096 && !self.snapshot_fields.contains_key(&field.obj) {
                    return field_state(doc, field, &self.doc);
                }
                let template = self.snapshot_fields.entry(field.obj).or_insert_with(|| {
                    let mut state = field_state(doc, field, &self.doc);
                    state.value.clear();
                    state
                });
                let mut state = template.clone();
                state.name.clone_from(&field.name);
                state.value.clone_from(&field.value);
                state.readonly = field.read_only();
                state.required = field.has(pdfcraft_forms::flags::REQUIRED);
                state
            })
            .collect();
        let mut states = std::sync::Arc::new(states);
        if let Ok(mut runtime) = self.runtime.lock() {
            runtime.stamp_fields(&mut states);
        }
        self.last_snapshot = Some(std::sync::Arc::clone(&states));
        states
    }

    /// Forget the per-edit calculation plan after a calculation source is changed.
    pub(crate) fn invalidate_calculations(&mut self) {
        self.calculations = None;
    }

    /// Refresh structural/document sources between batch children, retaining the realm,
    /// accumulated output and the current viewer snapshot. Ordinary value edits reuse caches.
    pub(crate) fn refresh_after_batch_edit(&mut self, cos: &pdfcraft_cos::Document, edit: &Edit) {
        if matches!(edit, Edit::SetFieldValue { .. } | Edit::ResetForm { .. } | Edit::ApplyScriptChanges { .. } | Edit::Batch { .. }) {
            return;
        }
        let mut current = Self::new(cos, &self.doc.file_name, self.doc.runtime_highlight);
        current.doc.zoom = self.doc.zoom;
        current.doc.page = self.doc.page;
        current.doc.layers = std::mem::take(&mut self.doc.layers);
        self.doc = current.doc;
        self.doc_scripts = current.doc_scripts;
        self.calculations = None;
        self.invalidate_field_snapshots();
    }

    /// A runner for `cos`: what scripts read about the document (pages, info, whether it is
    /// an XFA form) and its document-level scripts, read once. `highlight`: whether the viewer
    /// highlights form fields (`app.runtimeHighlight`).
    pub fn new(cos: &pdfcraft_cos::Document, file_name: &str, highlight: bool) -> JsRunner {
        let xfa = pdfcraft_xfa::xfa_shape(cos).is_some();
        #[cfg(test)]
        SNAPSHOT_WORK.with(|c| {
            let (g, p) = c.get();
            c.set((g + 1, p));
        });
        let pages = pdfcraft_model::pages(cos);
        // The page templates a script can show or add a page from (#1429).
        let templates = pdfcraft_organize::templates(cos).into_iter().map(|t| (t.name, t.hidden)).collect();
        let doc = pdfcraft_js::DocInfo {
            file_name: file_name.to_string(),
            num_pages: pages.len(),
            page: 0,
            info: info(cos),
            page_boxes: pdfcraft_organize::page_boxes(cos).unwrap_or_default(),
            page_rotations: pages.iter().map(|page| page.rotation(cos)).collect(),
            xfa,
            templates,
            zoom: 100.0,
            runtime_highlight: highlight,
            icon_epoch: 0,
            icon_versions: Default::default(),
            layers: Vec::new(),
        };
        // Once XFA owns the form, the PDF container's scripts belong to its fallback view.
        // Keep them in the file and in Document JavaScripts, but do not initialize an
        // AcroForm context with them: a viewer-compatibility alert would be misleading.
        // Packets alone are not enough: static XFA and an unlaid-out shell keep their scripts.
        let xfa_active = xfa && pdfcraft_xfa::existing_layout(cos).is_some();
        let doc_scripts = if xfa_active { Vec::new() } else { pdfcraft_forms::document_scripts(cos) };
        JsRunner {
            doc,
            doc_scripts,
            output: JsOutput::default(),
            refused: None,
            callbacks_touched_realm: false,
            #[cfg(not(target_arch = "wasm32"))]
            callback_started: None,
            #[cfg(not(target_arch = "wasm32"))]
            callback_budget: EDIT_CALLBACK_TIME,
            runtime: Default::default(),
            calculations: None,
            snapshot_fields: Default::default(),
            last_snapshot: None,
        }
    }

    /// Run `job` in the document's realm within the time this runner's callbacks have left.
    fn dispatch(&mut self, job: pdfcraft_js::session::Job) -> Outcome {
        #[cfg(not(target_arch = "wasm32"))]
        let remaining = self.callback_time_left();
        let o = match self.runtime.lock() {
            #[cfg(not(target_arch = "wasm32"))]
            Ok(mut runtime) if !remaining.is_zero() => runtime.run_with_limit(job, &[], remaining),
            #[cfg(not(target_arch = "wasm32"))]
            Ok(_) => Outcome {
                execution_refused: true,
                realm_untouched: true,
                error: Some("form script callbacks exceeded their shared execution budget".into()),
                ..Default::default()
            },
            #[cfg(target_arch = "wasm32")]
            Ok(mut runtime) => runtime.run(job, &[]),
            Err(_) => Outcome { execution_refused: true, error: Some("document script runtime is unavailable".into()), ..Default::default() },
        };
        self.callbacks_touched_realm |= !o.realm_untouched;
        o
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn callback_time_left(&mut self) -> std::time::Duration {
        self.callback_budget.saturating_sub(self.callback_started.get_or_insert_with(std::time::Instant::now).elapsed())
    }

    /// Hold this runner's callbacks, from now, to `budget` together.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn limit_callbacks(&mut self, budget: std::time::Duration) {
        self.callback_budget = budget;
        self.callback_started = Some(std::time::Instant::now());
    }
}

/// How long the field scripts one edit runs may take together.
#[cfg(not(target_arch = "wasm32"))]
const EDIT_CALLBACK_TIME: std::time::Duration = std::time::Duration::from_secs(10);

/// Longest the document scripts, and the calculations a value they set starts, may run together
/// as a document opens. Real forms' document scripts define functions and set a few fields, in
/// milliseconds; a script past this is stopped and nothing it did applies.
const OPENING_TIME: std::time::Duration = std::time::Duration::from_secs(3);

/// Index calculation sources by PDF object identity, retaining their matching snapshot positions.
pub(crate) fn calculation_scripts(cos: &pdfcraft_cos::Document, fields: &[Field]) -> Vec<(usize, String)> {
    #[cfg(test)]
    SNAPSHOT_WORK.with(|c| {
        let (g, p) = c.get();
        c.set((g, p + 1));
    });
    let by_object: std::collections::HashMap<_, _> = fields.iter().enumerate().map(|(i, f)| (f.obj, (i, f))).collect();
    pdfcraft_forms::calculation_order(cos, fields)
        .fields
        .iter()
        .filter_map(|ordered| {
            let (index, field) = by_object.get(&ordered.obj)?;
            let script = field.actions.scripts.calculate.clone().or_else(|| {
                let source = pdfcraft_forms::af::calculate_js(&field.actions.calculate)?;
                Some(match &field.actions.calculate {
                    pdfcraft_forms::af::Calculate::Simple { .. } => format!("event.value = {source}"),
                    _ => source,
                })
            })?;
            Some((*index, script))
        })
        .collect()
}

/// The field highlight the last of `requests` that sets it asks for (`app.runtimeHighlight`).
fn last_highlight(requests: &[Request]) -> Option<bool> {
    requests.iter().rev().find_map(|r| match r {
        Request::Highlight(on) => Some(*on),
        _ => None,
    })
}

/// The Info dictionary as `this.info` keys (lower-case).
fn info(cos: &pdfcraft_cos::Document) -> Vec<(String, String)> {
    let Some(d) = cos.trailer().get(b"Info").map(|i| cos.resolve(i)).and_then(|i| i.as_dict().cloned()) else { return Vec::new() };
    d.iter()
        .filter_map(|(k, v)| match &*cos.resolve(v) {
            pdfcraft_cos::Object::String(s) => Some((String::from_utf8_lossy(k).to_lowercase(), s.to_text())),
            _ => None,
        })
        .collect()
}

impl Scripts for JsRunner {
    fn stopped(&self) -> bool {
        self.refused.is_some()
    }

    /// Run field `target`'s script for `event` over the form's fields, keeping what it showed and
    /// asked for; a refusal carries its last message.
    fn run(&mut self, event: FieldEvent, script: &str, target: &Field, value: &str, fields: &[Field], doc: &pdfcraft_cos::Document) -> ScriptResult {
        let unchanged = || ScriptResult { rc: true, value: value.to_string(), value_set: false, changes: Vec::new(), message: None };
        if self.stopped() {
            return unchanged();
        }
        #[cfg(not(target_arch = "wasm32"))]
        if self.callback_time_left().is_zero() {
            self.refused = Some("form script callbacks exceeded their shared execution budget".into());
            return unchanged();
        }
        let states = self.callback_fields(doc, fields);
        let mut ev = pdfcraft_js::Event::field(event.name(), &target.name, value);
        ev.target_id = Some((u64::from(target.obj.num) << 16) | u64::from(target.obj.generation));
        let calculations = self.calculations.get_or_insert_with(|| calculation_scripts(doc, fields)).clone();
        let job = pdfcraft_js::session::Job {
            script: script.into(),
            event: ev,
            doc: self.doc.clone(),
            fields: states,
            doc_scripts: self.doc_scripts.clone(),
            calculations,
            timer: None,
        };
        let o = self.dispatch(job);
        self.output.absorb(&o);
        if o.execution_refused || o.reset_limit_exceeded || o.calculation_limit_exceeded {
            self.refused = Some(o.error.clone().unwrap_or_else(|| "form script exceeded its execution budget".into()));
            return unchanged();
        }
        // The edit's later scripts read the field highlight this one set.
        if let Some(on) = last_highlight(&o.requests) {
            self.doc.runtime_highlight = on;
        }
        // Most field callbacks only set event.value. Hand the unique snapshot to the
        // session so stamping field identities does not clone every field. Reconstruct
        // the baseline only for a callback that also wrote to Field objects.
        let changes = if o.changed.is_empty() {
            Vec::new()
        } else {
            let baseline = self.callback_fields(doc, fields);
            changes(&baseline, &o.changed, &o.formatted)
        };
        if changes.iter().any(|change| {
            *change != FieldChange { name: change.name.clone(), object: change.object, value: change.value.clone(), ..Default::default() }
        }) {
            self.invalidate_field_snapshots();
        }
        if o.error.is_some() {
            // As in Acrobat, a failing script leaves the value alone (the error goes to the
            // console); what it wrote to other fields before it failed stays written.
            return ScriptResult { rc: true, value: value.to_string(), value_set: false, changes, message: None };
        }
        ScriptResult {
            rc: o.rc,
            value: o.value.clone(),
            value_set: o.value_set,
            changes,
            message: (!o.rc).then(|| o.alerts.last().map(|m| m.text.clone())).flatten(),
        }
    }

    /// Retry appearance formatting in isolation so the font fallback cannot replay persistent side effects.
    fn rerun_with_english_dates(
        &mut self,
        event: FieldEvent,
        script: &str,
        target: &Field,
        value: &str,
        fields: &[Field],
        doc: &pdfcraft_cos::Document,
    ) -> Option<ScriptResult> {
        if self.stopped() {
            return None;
        }
        #[cfg(not(target_arch = "wasm32"))]
        if self.callback_time_left().is_zero() {
            self.refused = Some("form script callbacks exceeded their shared execution budget".into());
            return None;
        }
        let states = self.callback_fields(doc, fields);
        let mut ev = pdfcraft_js::Event::field(event.name(), &target.name, value);
        ev.target_id = Some(field_object_id(target.obj));
        let calculations = self.calculations.get_or_insert_with(|| calculation_scripts(doc, fields));
        #[cfg(target_arch = "wasm32")]
        let o = pdfcraft_js::with_english_printd(true, || {
            pdfcraft_js::run_shared_calculations(script, &ev, &self.doc, states, &self.doc_scripts, calculations, Limits::default())
        });
        #[cfg(not(target_arch = "wasm32"))]
        let o = {
            let job = pdfcraft_js::session::Job {
                script: script.into(),
                event: ev,
                doc: self.doc.clone(),
                fields: states,
                doc_scripts: self.doc_scripts.clone(),
                calculations: calculations.clone(),
                timer: None,
            };
            let remaining = self.callback_time_left();
            let outcome = if remaining.is_zero() {
                Outcome { execution_refused: true, ..Default::default() }
            } else if let Ok(mut runtime) = self.runtime.lock() {
                runtime.run_english_retry(job, remaining)
            } else {
                Outcome { execution_refused: true, error: Some("document script runtime is unavailable".into()), ..Default::default() }
            };
            if outcome.execution_refused {
                self.refused = Some(outcome.error.unwrap_or_else(|| "form script callbacks exceeded their shared execution budget".into()));
                return None;
            }
            outcome
        };
        if o.error.is_some() || o.reset_limit_exceeded || o.calculation_limit_exceeded {
            return None;
        }
        Some(ScriptResult { rc: o.rc, value: o.value.clone(), value_set: o.value_set, changes: Vec::new(), message: None })
    }

    /// On the console, as a script error: the field kept its value.
    fn refused(&mut self, why: &str) {
        self.output.errors.push(format!("A script set a value the field does not take, so the field keeps its own: {why}"));
    }
}

/// A document-level JavaScript: its name and source.
pub fn document_scripts(cos: &pdfcraft_cos::Document) -> Vec<(String, String)> {
    pdfcraft_forms::document_scripts_named(cos)
}

impl crate::Document {
    /// Field Properties ▸ Actions: field `name`'s action per trigger.
    pub fn field_actions(&self, name: &str) -> Vec<(pdfcraft_forms::Trigger, pdfcraft_forms::FieldAction)> {
        self.editor.as_ref().and_then(|e| pdfcraft_forms::field_actions(&e.cos, name).ok()).unwrap_or_default()
    }

    /// Field Properties ▸ Actions: how many actions are chained after each trigger's first one.
    pub fn field_action_chains(&self, name: &str) -> Vec<(pdfcraft_forms::Trigger, usize)> {
        self.editor.as_ref().and_then(|e| pdfcraft_forms::field_action_chains(&e.cos, name).ok()).unwrap_or_default()
    }

    /// Document JavaScripts (name, source), in name order.
    pub fn document_scripts(&self) -> Vec<(String, String)> {
        self.editor.as_ref().map(|e| document_scripts(&e.cos)).unwrap_or_default()
    }
}

/// When a signature field's XFA signing scripts run ([`Session::run_sign_event`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignEvent {
    /// Just before the field is signed (`preSign`): what it changes is signed too.
    Before,
    /// Once the field is signed (`postSign`).
    After,
}

impl SignEvent {
    /// The template's name for the event.
    pub fn activity(self) -> &'static str {
        match self {
            SignEvent::Before => "preSign",
            SignEvent::After => "postSign",
        }
    }
}

/// A PDF document action dispatched by the host through its existing AcroForm session.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DocumentScriptEvent {
    CatalogOpen,
    WillSave,
    WillPrint,
}

impl DocumentScriptEvent {
    fn name(self) -> &'static str {
        match self {
            Self::CatalogOpen => "Open",
            Self::WillSave => "WillSave",
            Self::WillPrint => "WillPrint",
        }
    }

    /// Where the catalog keeps this event's actions.
    fn trigger(self) -> pdfcraft_forms::DocumentTrigger {
        match self {
            Self::CatalogOpen => pdfcraft_forms::DocumentTrigger::Open,
            Self::WillSave => pdfcraft_forms::DocumentTrigger::WillSave,
            Self::WillPrint => pdfcraft_forms::DocumentTrigger::WillPrint,
        }
    }
}

/// Whether a script job runs as the document opens, and as what.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Opening {
    /// Not as the document opens.
    No,
    /// The catalog's `/OpenAction`: its changes are one undoable edit, as any action's.
    OpenAction,
    /// The document-level scripts (ISO 32000-2 §12.6.4.17), run unasked from a file that may be
    /// hostile: they have [`OPENING_TIME`] together with the calculations their changes start
    /// (past it, or past their work limits, nothing they did applies), their requests go back
    /// for the caller to note, and on a signed document their field changes don't apply.
    DocumentScripts,
}

impl Opening {
    /// How a catalog action for `event` runs.
    fn action(event: DocumentScriptEvent) -> Self {
        if event == DocumentScriptEvent::CatalogOpen { Self::OpenAction } else { Self::No }
    }
}

/// Keep only what a script that ran unasked (on opening, before saving or printing) may ask
/// the viewer for: highlighting, zoom, focus and the page shown. Opening a URL, a file, mail or
/// a dialog needs a click.
fn unasked_requests(requests: &mut Vec<Request>) {
    requests
        .retain(|r| matches!(r, Request::Highlight(_) | Request::Zoom(_) | Request::Focus(_) | Request::FocusField { .. } | Request::GoToPage(_)));
}

impl Session {
    /// Preferences ▸ JavaScript ▸ Use JavaScript (on by default).
    pub fn set_javascript(&mut self, on: bool) {
        self.js_off = !on;
        if !on {
            for doc in &mut self.docs {
                replace_runtime(&mut doc.js_runtime);
            }
        }
    }

    /// Whether JavaScript is on (Preferences ▸ JavaScript ▸ Use JavaScript).
    pub fn javascript(&self) -> bool {
        !self.js_off
    }

    /// Whether the viewer highlights form fields (Highlight fields), which forms' scripts read as
    /// `app.runtimeHighlight`. A script that changes it asks for [`Request::Highlight`]; the
    /// viewer then calls this with the new setting.
    pub fn set_field_highlight(&mut self, on: bool) {
        self.field_highlight = on;
    }

    /// What scripts printed or asked for since the last call (alerts, console, print, …).
    pub fn take_js_output(&mut self, id: DocId) -> JsOutput {
        self.docs.iter_mut().find(|d| d.id == id).map(|d| std::mem::take(&mut d.js_output)).unwrap_or_default()
    }

    /// The last field-highlight change (`app.runtimeHighlight`) scripts asked for in document
    /// `id`, taken out of its waiting output; the rest stays for [`Session::take_js_output`].
    pub fn take_js_highlight(&mut self, id: DocId) -> Option<bool> {
        let doc = self.docs.iter_mut().find(|d| d.id == id)?;
        let mut last = None;
        doc.js_output.requests.retain(|r| match r {
            Request::Highlight(on) => {
                last = Some(*on);
                false
            }
            _ => true,
        });
        last
    }

    /// Widget `widget` of field `name` in document `id` gained or lost focus: on a laid-out XFA form,
    /// run the field's `enter` or `exit` scripts, as one undoable edit when they change something
    /// (and none when they don't). An exit that the field's new value already ran (the value's
    /// change runs it) isn't run a second time. Returns whether the document changed; what the
    /// scripts showed or asked for is in [`Session::take_js_output`].
    pub fn field_focus(&mut self, id: DocId, name: &str, widget: usize, focus: FieldFocus) -> Result<bool, EditError> {
        self.field_focus_target(id, name, None, widget, focus)
    }

    /// Exits already run by the previous edit in the same UI input pass.
    pub fn xfa_focus_exits(&self, id: DocId) -> Option<(u64, std::collections::HashSet<String>)> {
        let doc = self.get(id)?;
        (!doc.xfa_exited.is_empty()).then(|| (doc.xfa_removal_epoch(), doc.xfa_exited.clone()))
    }

    /// Keep those exits until the UI delivers the corresponding focus transition.
    pub fn preserve_xfa_focus_exits(&mut self, id: DocId, previous: (u64, std::collections::HashSet<String>)) {
        if let Ok(doc) = self.doc_mut(id)
            && doc.xfa.is_some()
            && doc.xfa_removal_epoch() == previous.0
        {
            doc.xfa_exited.extend(previous.1);
        }
    }

    /// [`Session::field_focus`] for the field object `target` ([`field_object_id`]) when given:
    /// of fields sharing `name`, the one that gained or lost focus runs its own script.
    pub fn field_focus_target(&mut self, id: DocId, name: &str, target: Option<u64>, widget: usize, focus: FieldFocus) -> Result<bool, EditError> {
        if self.js_off {
            return Ok(false);
        }
        let doc = self.doc_mut(id)?;
        let Some(tpl) = doc.xfa_template.clone().filter(|t| pdfcraft_xfa::has_focus_scripts(t)) else {
            // An AcroForm widget's own On Focus / On Blur JavaScript (#269).
            let trigger = match focus {
                FieldFocus::Enter => pdfcraft_forms::Trigger::OnFocus,
                FieldFocus::Exit => pdfcraft_forms::Trigger::OnBlur,
            };
            return self.field_trigger_target(id, name, target, widget, trigger);
        };
        let Some(cos) = doc.editor.as_ref().map(|e| &e.cos) else { return Ok(false) };
        let Some(som) = doc
            .form
            .iter()
            .find(|f| f.name == name && target.is_none_or(|t| field_object_id(f.obj) == t))
            .and_then(|f| crate::xfa::widget_som(cos, f, widget))
        else {
            return Ok(false);
        };
        let activity = match focus {
            FieldFocus::Enter => "enter",
            FieldFocus::Exit => "exit",
        };
        if !crate::xfa::has_event(cos, &tpl, &som, activity) {
            doc.xfa_exited.remove(&som);
            return Ok(false);
        }
        // Gaining focus starts afresh; losing it runs the exit unless the change just did.
        if doc.xfa_exited.remove(&som) && focus == FieldFocus::Exit {
            return Ok(false);
        }
        let before = doc.generation;
        self.apply(id, Edit::XfaEvent { som, activity: activity.into() })?;
        Ok(self.get(id).is_some_and(|d| d.generation != before))
    }

    /// Widget `widget` (0-based) of AcroForm field `name` in document `id` saw `trigger`: the
    /// pointer entered, left, pressed or released it, or it gained or lost the focus. Run that
    /// widget's JavaScript action for the trigger, if it has one, in the document's realm, with
    /// `event.type` "Field" and `event.name` "Mouse Enter", "Mouse Exit", "Mouse Down", "Mouse
    /// Up", "Focus" or "Blur" (#269, ported from #344), then those of the actions chained after
    /// it (`/Next`). What each action changes is one undoable edit.
    /// Returns whether the document changed; what the script showed or asked for is in
    /// [`Session::take_js_output`]. Pointer and focus scripts run unasked, so they may not
    /// print, open Save As or show a panel; Mouse Down and Mouse Up come from a click and may.
    /// Nothing runs on an XFA form (its own events run instead), with JavaScript off, or for a
    /// widget with no JavaScript for the trigger.
    pub fn field_trigger(&mut self, id: DocId, name: &str, widget: usize, trigger: pdfcraft_forms::Trigger) -> Result<bool, EditError> {
        self.field_trigger_target(id, name, None, widget, trigger)
    }

    /// [`Session::field_trigger`] for the field object `target` ([`field_object_id`]) when given:
    /// of fields sharing `name`, the one the pointer is on runs its own script.
    pub fn field_trigger_target(
        &mut self,
        id: DocId,
        name: &str,
        target: Option<u64>,
        widget: usize,
        trigger: pdfcraft_forms::Trigger,
    ) -> Result<bool, EditError> {
        use pdfcraft_forms::Trigger;
        if self.js_off {
            return Ok(false);
        }
        let doc = self.get(id).ok_or(EditError::NoDocument)?;
        if doc.info.xfa.is_some() {
            return Ok(false);
        }
        let Some(cos) = doc.editor.as_ref().map(|e| &e.cos) else { return Ok(false) };
        let field = doc
            .form
            .iter()
            .find(|f| f.name == name && target.is_none_or(|t| field_object_id(f.obj) == t))
            .ok_or_else(|| EditError::Invalid(format!("there is no field named {name:?}")))?;
        let Some(w) = field.widgets.get(widget) else { return Ok(false) };
        let scripts = pdfcraft_forms::widget_scripts(cos, w.obj, trigger);
        if scripts.is_empty() {
            return Ok(false);
        }
        let target_id = Some(field_object_id(field.obj));
        let event = match trigger {
            Trigger::OnFocus => "Focus",
            Trigger::OnBlur => "Blur",
            other => other.label(),
        };
        let before = doc.generation;
        let mut out = JsOutput::default();
        // Each action of a /Next chain runs on its own, as Acrobat runs them: one that fails
        // doesn't stop the next.
        for script in scripts {
            let o = match self.run_javascript_job(id, &script, (Some(name), target_id), &[], Some(event), Opening::No) {
                Ok(o) => o,
                Err(e) => {
                    out.errors.push(e.to_string());
                    continue;
                }
            };
            if matches!(trigger, Trigger::MouseUp | Trigger::MouseDown) {
                out.append(JsOutput {
                    alerts: o.alerts,
                    console: o.console,
                    requests: o.requests,
                    errors: o.error.into_iter().chain(o.doc_errors.iter().cloned()).collect(),
                    doc_errors: o.doc_errors,
                });
            } else {
                out.absorb(&o);
            }
        }
        let doc = self.doc_mut(id)?;
        doc.js_output.append(out);
        Ok(doc.generation != before)
    }

    /// Run signature field `field`'s XFA signing scripts for `event` in document `id`: `preSign`
    /// before it is signed, `postSign` after, as one undoable step, as a form's signing events run
    /// (DA 31's dates the signature and locks the date). `Ok(false)`, with nothing changed, when
    /// there are none: not a laid-out XFA form, JavaScript off, no such field, or no such script.
    /// What the scripts said or asked for is in [`Session::take_js_output`].
    pub fn run_sign_event(&mut self, id: DocId, field: &str, event: SignEvent) -> Result<bool, EditError> {
        if self.get(id).is_none() {
            return Err(EditError::NoDocument);
        }
        let Some(som) = self.sign_event_som(id, field, event) else { return Ok(false) };
        self.apply(id, Edit::XfaEvent { som, activity: event.activity().into() })?;
        Ok(true)
    }

    /// Whether signature field `field` of document `id` has XFA signing scripts for `event` that
    /// [`Session::run_sign_event`] would run, without running them.
    pub fn sign_event_scripted(&self, id: DocId, field: &str, event: SignEvent) -> bool {
        self.sign_event_som(id, field, event).is_some()
    }

    /// The SOM path of signature field `field` when it has scripts for `event` to run.
    fn sign_event_som(&self, id: DocId, field: &str, event: SignEvent) -> Option<String> {
        if self.js_off {
            return None;
        }
        let doc = self.get(id)?;
        let (tpl, editor) = (doc.xfa_template.as_ref()?, doc.editor.as_ref()?);
        let f = doc.form.iter().find(|f| f.name == field)?;
        crate::xfa::scripted_som(&editor.cos, tpl, f, event.activity())
    }

    /// Run `script` in document `id`, for a button (`target`: the field, event "Mouse Up") or
    /// the console (no target). Field changes and `resetForm` are applied as one undoable step;
    /// everything else the script asked for is returned.
    pub fn run_javascript(&mut self, id: DocId, script: &str, target: Option<&str>) -> Result<Outcome, EditError> {
        self.run_javascript_answers(id, script, target, &[])
    }

    /// Run a button/console event with ordered headless prompt answers and commit field changes as one undo step.
    pub fn run_javascript_answers(
        &mut self,
        id: DocId,
        script: &str,
        target: Option<&str>,
        answers: &[Option<String>],
    ) -> Result<Outcome, EditError> {
        self.run_javascript_answers_target(id, script, target, None, answers)
    }
    /// Run with an optional exact PDF field identity; name-only callers keep first-match behavior.
    pub fn run_javascript_target(&mut self, id: DocId, script: &str, target: Option<&str>, target_id: Option<u64>) -> Result<Outcome, EditError> {
        self.run_javascript_answers_target(id, script, target, target_id, &[])
    }
    /// Exact-target counterpart of run_javascript_answers, including deterministic prompt replies.
    pub fn run_javascript_answers_target(
        &mut self,
        id: DocId,
        script: &str,
        target: Option<&str>,
        target_id: Option<u64>,
        answers: &[Option<String>],
    ) -> Result<Outcome, EditError> {
        self.run_javascript_job(id, script, (target, target_id), answers, None, Opening::No)
    }

    /// Run document `id`'s document-level scripts as it opens, in its retained realm, which then
    /// holds what they defined for its later scripts (they don't run again). See
    /// [`Opening::DocumentScripts`] for what they may take and do.
    pub(crate) fn run_opening_javascript(&mut self, id: DocId) -> Result<Outcome, EditError> {
        self.run_javascript_job(id, "", (None, None), &[], None, Opening::DocumentScripts)
    }

    /// Opening document `id`: its document-level scripts run once (ISO 32000-2 §12.6.4.17: "When
    /// the document is opened, all of the actions in this name tree shall be executed"), then the
    /// catalog `/OpenAction`'s JavaScript, in the document's retained realm (#269). With
    /// JavaScript off nothing runs. An XFA form whose layout is active runs its own opening
    /// scripts instead; an XFA form shown from its AcroForm fields (a static form) runs its
    /// document-level scripts too, as some hide their "your viewer may not be compatible" field
    /// that way, but not its open actions. What the document scripts change in the form is one
    /// more revision, not an edit ([`Session::keep_opening_revision`]). What the scripts showed
    /// or asked for waits in [`Session::take_js_output`].
    pub(crate) fn run_open_scripts(&mut self, id: DocId) {
        if self.js_off {
            return;
        }
        let Some(doc) = self.get(id) else { return };
        let xfa = doc.info.xfa.is_some();
        let laid_out = xfa && doc.editor.as_ref().is_none_or(|e| pdfcraft_xfa::existing_layout(&e.cos).is_some());
        let has_document_scripts = !laid_out && !doc.document_scripts().is_empty();
        let opens = match doc.editor.as_ref() {
            Some(e) if !xfa => pdfcraft_forms::document_action_scripts(&e.cos, pdfcraft_forms::DocumentTrigger::Open),
            _ => Vec::new(),
        };
        if !has_document_scripts && opens.is_empty() {
            return;
        }
        let mut out = JsOutput::default();
        let mut stopped = false;
        if has_document_scripts {
            // They run before the open action, which then finds the realm set up and doesn't run
            // them again.
            let before = (std::sync::Arc::clone(&doc.form), doc.editor.as_ref().and_then(|e| e.undo.last()).map(|s| s.5));
            match self.run_opening_javascript(id) {
                Ok(mut o) => {
                    stopped = o.execution_refused;
                    // Not through `absorb`'s filter, which words what it drops as a field script's.
                    let mut asked = JsOutput { requests: std::mem::take(&mut o.requests), ..JsOutput::default() };
                    out.absorb(&o);
                    asked.drop_unasked_requests();
                    out.append(asked);
                    if let Err(e) = self.keep_opening_revision(id, before) {
                        stopped = true;
                        out.errors.push(format!("The document's scripts could not be applied: {e}"));
                    }
                }
                Err(e) => {
                    stopped = true;
                    out.errors.push(e.to_string());
                }
            }
        }
        // Document scripts stopped past their time or work, or whose changes could not apply,
        // end the opening's scripts: an open action would set them up again in a fresh realm.
        if !stopped {
            out.append(self.run_actions(id, DocumentScriptEvent::CatalogOpen, &opens));
        }
        unasked_requests(&mut out.requests);
        if let Some(doc) = self.docs.iter_mut().find(|d| d.id == id) {
            doc.js_output.append(out);
        }
    }

    /// Keep what the document scripts that just ran as document `id` opened changed in the form
    /// as one more revision rather than an edit, as an XFA form's opening scripts are: nothing to
    /// save, nothing to undo, and the document is not marked edited; Save As and printing carry
    /// it, and a warning names the fields. `before` is the form and the last undo step from
    /// before they ran: nothing happens when they added no step (they changed nothing, or the
    /// document is signed, whose signatures would then cover a revision fewer than it has).
    fn keep_opening_revision(
        &mut self,
        id: DocId,
        (form, last_step): (std::sync::Arc<Vec<Field>>, Option<crate::history::HistoryStep>),
    ) -> Result<(), EditError> {
        let mod_date = self.now().map(pdfcraft_cos::pdf_date);
        let doc = self.doc_mut(id)?;
        let Some(editor) = doc.editor.as_mut() else { return Ok(()) };
        if editor.undo.last().map(|s| s.5) == last_step {
            return Ok(());
        }
        let opts = pdfcraft_cos::SaveOptions { mod_date, ..pdfcraft_cos::SaveOptions::default() };
        let bytes = std::sync::Arc::new(pdfcraft_cos::write_incremental(&editor.cos, &opts).map_err(|e| EditError::Write(e.to_string()))?);
        // Password fields' values are not written to the file (#3943): the open document keeps them.
        let typed = pdfcraft_forms::password_values(&editor.cos);
        let mut reopened =
            pdfcraft_cos::Document::open_with_password(bytes.clone(), editor.keys.reopen.as_deref()).map_err(|e| EditError::Reopen(e.to_string()))?;
        pdfcraft_forms::restore_password_values(&mut reopened, &typed).map_err(|e| EditError::Reopen(e.to_string()))?;
        for line in editor.cos.repair_log() {
            if !reopened.repair_log().contains(line) {
                reopened.note_repair(line.clone());
            }
        }
        // The step the changes were applied as goes: opening is not an edit. Only the saved base
        // moves; `file`, the file on disk that a save replaces, stays.
        editor.undo.pop();
        editor.redo.clear();
        editor.cos = reopened;
        editor.saved = bytes;
        Self::sync_dirty(doc);
        doc.generation += 1;
        let earlier = doc.info.warnings.clone();
        Self::refresh(doc).inspect_err(|_| Self::show_released(doc))?;
        // The file is inspected afresh: keep what earlier steps of opening said.
        let kept: Vec<String> = earlier.into_iter().filter(|w| !doc.info.warnings.contains(w)).collect();
        doc.info.warnings.splice(0..0, kept);
        let old: std::collections::HashMap<_, _> = form.iter().map(|f| (f.obj, f)).collect();
        let names: Vec<&str> = doc.form.iter().filter(|f| old.get(&f.obj).is_none_or(|o| *o != *f)).map(|f| f.name.as_str()).collect();
        if names.is_empty() {
            return Ok(());
        }
        let shown = names.iter().take(5).copied().collect::<Vec<_>>().join(", ");
        let more = if names.len() > 5 { format!(" and {} more", names.len() - 5) } else { String::new() };
        let warning = format!(
            "This document's scripts changed {} form field{} on opening ({shown}{more}); saving keeps those changes",
            names.len(),
            if names.len() == 1 { "" } else { "s" }
        );
        // An XFA form's notes survive the document being inspected again after edits.
        if doc.info.xfa.is_some() {
            crate::xfa_form::note_warnings(&mut doc.xfa_warnings, std::slice::from_ref(&warning));
        }
        doc.info.warnings.push(warning);
        Ok(())
    }

    /// Run the catalog's JavaScript actions for document event `event` (`/AA /WS` before a save,
    /// `/AA /WP` before printing, `/OpenAction` on opening) in document `id`'s retained realm.
    /// Each action's field changes are one undoable edit. A failing action is reported in the
    /// output and the next one still runs; it never stops the save or print, which must not
    /// lose the user's work. Requests are limited to what an unasked script may make. With
    /// JavaScript off, on an XFA form, or with no such action, nothing runs.
    pub fn run_document_actions(&mut self, id: DocId, event: DocumentScriptEvent) -> JsOutput {
        if self.js_off {
            return JsOutput::default();
        }
        let Some(doc) = self.get(id).filter(|d| d.info.xfa.is_none()) else { return JsOutput::default() };
        let scripts = doc.editor.as_ref().map(|e| pdfcraft_forms::document_action_scripts(&e.cos, event.trigger())).unwrap_or_default();
        self.run_actions(id, event, &scripts)
    }

    fn run_actions(&mut self, id: DocId, event: DocumentScriptEvent, scripts: &[String]) -> JsOutput {
        let mut out = JsOutput::default();
        for script in scripts {
            match self.run_javascript_job(id, script, (None, None), &[], Some(event.name()), Opening::action(event)) {
                Ok(o) => out.absorb(&o),
                Err(e) => out.errors.push(format!("{} script: {e}", event.name())),
            }
        }
        unasked_requests(&mut out.requests);
        out
    }

    /// Run an explicitly dispatched PDF document action in the document's retained runtime.
    pub fn run_document_script_event(&mut self, id: DocId, event: DocumentScriptEvent, script: &str) -> Result<Outcome, EditError> {
        self.run_javascript_job(id, script, (None, None), &[], Some(event.name()), Opening::No)
    }

    /// Route generated XFA clicks to the XFA engine, or run a synchronous AcroForm job and apply its outcome.
    fn run_javascript_job(
        &mut self,
        id: DocId,
        script: &str,
        (target, target_id): (Option<&str>, Option<u64>),
        answers: &[Option<String>],
        event_name: Option<&'static str>,
        opening_kind: Opening,
    ) -> Result<Outcome, EditError> {
        let opening = opening_kind != Opening::No;
        if self.js_off {
            return Err(EditError::Invalid("JavaScript is turned off (Preferences → JavaScript)".into()));
        }
        let doc = self.get(id).ok_or(EditError::NoDocument)?;
        let cos = doc.editor.as_ref().map(|e| e.cos.clone()).ok_or_else(|| EditError::ReadOnly(doc.read_only_reason.clone().unwrap_or_default()))?;
        validate_script_target(target, target_id, &doc.form)?;
        // A button PdfCraft generated from an XFA template runs its XFA click script, its
        // message boxes taking `answers` (then their buttons' safe default: nobody is asked).
        if event_name.is_none_or(|n| n == "Mouse Up")
            && let Some(som) = xfa_click_som(doc, &cos, target, target_id)
        {
            self.xfa_answers = Some(crate::xfa::XfaAnswers { given: answers.to_vec(), ..Default::default() });
            // The click returns only the output of its own edit; output from opening or from earlier edits stays.
            let ran = self.with_own_js_output(id, |s| s.apply(id, Edit::XfaEvent { som, activity: "click".into() }));
            // Not taken when the edit stopped before it ran the event: no later edit takes it.
            self.xfa_answers = None;
            let ((), out) = ran?;
            return Ok(xfa_click_outcome(out));
        }
        let mut runner = JsRunner::new(&cos, &doc.name, self.field_highlight);
        runner.doc.zoom = doc.js_zoom;
        runner.doc.page = doc.js_page;
        runner.doc.layers = crate::live_scripts::js_layers(&doc.info);
        let fields = pdfcraft_forms::fields(&cos);
        let states = std::sync::Arc::new(fields.iter().map(|f| crate::live_scripts::live_state(doc, &cos, f, &runner.doc)).collect::<Vec<_>>());
        let event = match target {
            Some(t) => pdfcraft_js::Event { will_commit: false, target_id, ..pdfcraft_js::Event::field(event_name.unwrap_or("Mouse Up"), t, "") },
            None => pdfcraft_js::Event::doc(event_name.unwrap_or("Console")),
        };
        let calculations = calculation_scripts(&cos, &fields);
        let runtime = doc.js_runtime.clone();
        let signed = doc.is_signed();
        let job = pdfcraft_js::session::Job {
            script: script.into(),
            event,
            doc: runner.doc,
            fields: states.clone(),
            doc_scripts: runner.doc_scripts,
            calculations,
            timer: None,
        };
        #[cfg(not(target_arch = "wasm32"))]
        let started = std::time::Instant::now();
        let mut o = {
            let mut runtime = runtime.lock().map_err(|_| EditError::Invalid("document script runtime is unavailable".into()))?;
            match opening_kind {
                #[cfg(not(target_arch = "wasm32"))]
                Opening::DocumentScripts => runtime.run_with_limit(job, answers, OPENING_TIME),
                _ => runtime.run(job, answers),
            }
        };
        // Requests of the document scripts as the document opens go back to the caller, which
        // notes what they may not do (`JsOutput::drop_unasked_requests`), all but the resets,
        // which apply, and the field highlight the calculations they start read.
        let mut asked = Vec::new();
        if opening_kind == Opening::DocumentScripts {
            if o.execution_refused || o.calculation_limit_exceeded || o.reset_limit_exceeded {
                let why = o.error.take().unwrap_or_else(|| "they exceeded their execution budget".into());
                o.error = Some(format!(
                    "The document's scripts were stopped as the document opened (they have {:.0} s and bounded work), so nothing they did applies: {why}",
                    OPENING_TIME.as_secs_f64()
                ));
            }
            (o.requests, asked) = std::mem::take(&mut o.requests).into_iter().partition(|r| matches!(r, Request::Reset(_) | Request::Highlight(_)));
            // A signed document is left as it was signed: its signatures would cover a revision
            // fewer than it then has.
            if signed {
                o.changed.clear();
                o.formatted.clear();
                o.requests.retain(|r| !matches!(r, Request::Reset(_)));
            }
        }
        let discard = o.execution_refused && !o.realm_untouched;
        // Console input is the user's, not the document's: only filling a field in is allowed
        // without modify permission; any other change to a field (its flags, look, geometry,
        // items or actions) is a change to the form (Table 22, bit 4).
        let properties = |c: &FieldChange| {
            // Spelled out so a property added to `FieldChange` must be placed here.
            let FieldChange {
                name: _,
                object: _,
                value: _,
                formatted: _,
                bound: _,
                read_only,
                required,
                display,
                rect,
                stroke_color,
                text_size,
                line_width,
                border_style,
                user_name,
                icon,
                text_color,
                fill_color,
                caption,
                options,
                actions,
            } = c;
            read_only.is_some()
                || required.is_some()
                || display.is_some()
                || rect.is_some()
                || stroke_color.is_some()
                || text_size.is_some()
                || line_width.is_some()
                || border_style.is_some()
                || user_name.is_some()
                || icon.is_some()
                || text_color.is_some()
                || fill_color.is_some()
                || caption.is_some()
                || options.is_some()
                || !actions.is_empty()
        };
        let console = target.is_none() && event_name.is_none() && !opening;
        // Without fill-forms permission too, the edit's own check names that refusal.
        let fill_only = {
            let doc = self.get(id).ok_or(EditError::NoDocument)?;
            doc.allows_form_filling() && !doc.allows_modification()
        };
        let result = if console && !o.execution_refused && fill_only && changes(&states, &o.changed, &o.formatted).iter().any(properties) {
            Err(EditError::NotPermitted("changes to the document"))
        } else {
            // The calculations the document scripts' changes start share the opening's time.
            #[cfg(not(target_arch = "wasm32"))]
            if opening_kind == Opening::DocumentScripts {
                self.opening_deadline = started.checked_add(OPENING_TIME);
            }
            let applied = self.apply_script_outcome(id, &states, o, opening, may_change_pages(target, &fields));
            #[cfg(not(target_arch = "wasm32"))]
            {
                self.opening_deadline = None;
            }
            applied
        };
        if discard || result.is_err() {
            self.invalidate_javascript(id);
        }
        result.map(|mut o| {
            o.requests.extend(asked);
            o
        })
    }

    /// Convert the worker snapshot delta and reset requests into permission-checked atomic document edits.
    pub(crate) fn apply_script_outcome(
        &mut self,
        id: DocId,
        states: &[pdfcraft_js::FieldState],
        mut o: Outcome,
        opening: bool,
        may_change_pages: bool,
    ) -> Result<Outcome, EditError> {
        if o.execution_refused {
            o.changed.clear();
            o.requests.clear();
            return Ok(o);
        }
        if o.calculation_limit_exceeded {
            return Err(EditError::Invalid(o.error.unwrap_or_else(|| "script calculation work limit exceeded".into())));
        }
        if o.reset_limit_exceeded {
            return Err(EditError::Invalid("script reset call limit exceeded; no script edits were committed".into()));
        }
        if o.requests.iter().any(|r| matches!(r, Request::Reset(_))) {
            let doc = self.get(id).ok_or(EditError::NoDocument)?;
            validate_reset_work(&doc.form, states, &o.requests)?;
        }
        let resets: Vec<Vec<String>> = o
            .requests
            .iter()
            .filter_map(|r| match r {
                Request::Reset(n) => Some(n.clone()),
                _ => None,
            })
            .collect();
        o.requests.retain(|r| !matches!(r, Request::Reset(_)));
        // Reset the PDF first, then apply the final live shadow. Compare against the
        // reset baseline so writes restoring an original value are not mistaken for no-ops.
        let mut baseline = std::borrow::Cow::Borrowed(states);
        let mut reset_document = if resets.is_empty() {
            None
        } else {
            let doc = self.get(id).ok_or(EditError::NoDocument)?;
            let editor = doc.editor.as_ref().ok_or_else(|| EditError::ReadOnly(doc.read_only_reason.clone().unwrap_or_default()))?;
            Some(editor.cos.clone())
        };
        // Pages from templates go in the same undo step, after the field changes (#1429). Only a
        // push button may change the pages, as for field scripts (`JsOutput`); a target that
        // names another field is refused that (CodeRabbit on #5332, [`may_change_pages`]).
        let button = may_change_pages;
        let mut pages = Vec::new();
        let (mut over, mut overlaid, mut not_button) = (false, None, false);
        for r in std::mem::take(&mut o.requests) {
            match r {
                Request::SpawnTemplate { .. } | Request::SetTemplateHidden { .. } if !button => not_button = true,
                Request::SpawnTemplate { .. } | Request::SetTemplateHidden { .. } if pages.len() >= MAX_TEMPLATE_PAGES => over = true,
                Request::SpawnTemplate { overlay: true, name, .. } => overlaid = overlaid.or(Some(name)),
                Request::SpawnTemplate { name, page, rename, overlay: false } => pages.push(Edit::SpawnTemplate { name, at: page, rename }),
                Request::SetTemplateHidden { name, hidden } => pages.push(Edit::SetTemplateHidden { name, hidden }),
                r => o.requests.push(r),
            }
        }
        // Said once, however many overlays the script asked for.
        if let Some(name) = overlaid {
            o.console.push(format!("Laying template {name} over an existing page isn't supported yet; ask for a new page (bOverlay false)"));
        }
        if not_button {
            o.console.push("A field script asked to add or show a page from a template; only a button may change the pages".into());
        }
        if over {
            o.console.push(format!("A script may add or show at most {MAX_TEMPLATE_PAGES} pages from templates at a time; the rest were left out"));
        }
        // The calculations the script's changes set off read the field highlight it asked for.
        if let Some(on) = last_highlight(&o.requests) {
            self.field_highlight = on;
        }
        let mut edits = Vec::new();
        for names in resets {
            let names = (!names.is_empty())
                .then(|| states.iter().filter(|field| reset_name_matches(&field.name, &names)).map(|field| field.name.clone()).collect::<Vec<_>>());
            if let Some(doc) = reset_document.as_mut() {
                // The preview includes dependent calculation writes as well as direct resets.
                let (reset, recalculated) = pdfcraft_forms::reset_with_counts(doc, names.as_deref())?;
                if !opening || reset != 0 || recalculated != 0 {
                    edits.push(Edit::ResetForm { names });
                }
            }
        }
        if let Some(doc) = reset_document {
            let mut values = std::collections::HashMap::new();
            for field in pdfcraft_forms::fields(&doc) {
                values.entry((u64::from(field.obj.num) << 16) | u64::from(field.obj.generation)).or_insert(field.value);
            }
            for field in baseline.to_mut() {
                if let Some(value) = field.object_id.and_then(|id| values.get(&id)) {
                    field.value.clone_from(value);
                }
            }
        }
        let changes = changes(&baseline, &o.changed, &o.formatted);
        let written: Vec<String> = changes.iter().filter(|c| c.display.is_some() || c.icon.is_some()).map(|c| c.name.clone()).collect();
        if !changes.is_empty() {
            edits.push(Edit::ApplyScriptChanges { changes });
        }
        edits.extend(pages);
        if !edits.is_empty() {
            self.apply(id, Edit::Batch { label: "Run JavaScript".into(), edits })?;
        }
        // The timers the script left, the layers it turned, and how fields show (#169).
        self.after_script(id, &o, &written);
        Ok(o)
    }

    /// The script errors not taken yet, out of what [`Session::take_js_output`] returns; the
    /// alerts, console lines and requests stay for that call. A document script's error taken
    /// here is reported again when the document scripts fail again on a later edit.
    pub fn take_js_errors(&mut self, id: DocId) -> Vec<String> {
        let Some(d) = self.docs.iter_mut().find(|d| d.id == id) else { return Vec::new() };
        d.js_output.doc_errors.clear();
        std::mem::take(&mut d.js_output.errors)
    }
}

/// A page's words for form-field detection, in user space (underscore runs split from the
/// text around them).
fn detection_words(text: &pdfcraft_render::PageText, info: &pdfcraft_render::PageInfo) -> Vec<pdfcraft_forms::detect::Word> {
    page_words(text, info).into_iter().map(|(text, rect)| pdfcraft_forms::detect::Word { text, rect }).collect()
}

/// A page's words in reading order, in user space ([x0, y0, x1, y1]); runs of underscores are
/// words of their own.
pub(crate) fn page_words(text: &pdfcraft_render::PageText, info: &pdfcraft_render::PageInfo) -> Vec<(String, [f64; 4])> {
    words_with(text, |x, y| info.view_to_user(x, y))
        .into_iter()
        .map(|(text, r)| (text, [f64::from(r[0]), f64::from(r[1]), f64::from(r[2]), f64::from(r[3])]))
        .collect()
}

#[cfg(test)]
thread_local! {
    /// Characters read to tell underscore runs from other words.
    static UNDERSCORE_CHARS_READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// A page's words in reading order, their boxes mapped from view space by `map` (and ordered
/// again, so that [x0, y0, x1, y1] holds whatever way `map` turns them).
pub(crate) fn words_with(text: &pdfcraft_render::PageText, map: impl Fn(f32, f32) -> [f32; 2]) -> Vec<(String, [f32; 4])> {
    let mut words: Vec<(String, [f32; 4])> = Vec::new();
    let mut last_line = u32::MAX;
    // A space glyph ends the word before it.
    let mut gap = false;
    // Whether the last word is an underscore run (a form's blank), which other glyphs don't join.
    let mut last_under = false;
    for (i, g) in text.glyphs.iter().enumerate() {
        let line = text.line_of.get(i).copied().unwrap_or(0);
        if g.text.trim().is_empty() {
            gap = true;
            continue;
        }
        let under = g.text.chars().all(|c| c == '_');
        #[cfg(test)]
        UNDERSCORE_CHARS_READ.with(|n| n.set(n.get() + g.text.len()));
        let breaks = words.is_empty() || gap || line != last_line || text.space_before.get(i).copied().unwrap_or(false) || last_under != under;
        gap = false;
        last_line = line;
        match words.last_mut() {
            Some((w, r)) if !breaks => {
                w.push_str(&g.text);
                r[0] = r[0].min(g.rect[0]);
                r[1] = r[1].min(g.rect[1]);
                r[2] = r[2].max(g.rect[2]);
                r[3] = r[3].max(g.rect[3]);
            }
            _ => {
                words.push((g.text.clone(), g.rect));
                last_under = under;
            }
        }
    }
    words
        .into_iter()
        .map(|(text, r)| {
            let a = map(r[0], r[1]);
            let b = map(r[2], r[3]);
            (text, [a[0].min(b[0]), a[1].min(b[1]), a[0].max(b[0]), a[1].max(b[1])])
        })
        .collect()
}

impl Session {
    /// Prepare a form ▸ automatic field detection: the fields `pages` (0-based; empty = all)
    /// seem to ask for, named from their labels, as (page, candidate). Scanned pages (a picture
    /// and no drawn shapes) are read from their pixels, see [`crate::scan_fields`].
    pub fn detect_fields(&self, id: DocId, pages: &[usize]) -> Vec<(usize, pdfcraft_forms::detect::Candidate)> {
        self.detect_fields_turned(id, pages).into_iter().map(|(page, c, _)| (page, c)).collect()
    }

    /// [`Self::detect_fields`], with how far each field turns (`/MK /R`) to read upright.
    fn detect_fields_turned(&self, id: DocId, pages: &[usize]) -> Vec<(usize, pdfcraft_forms::detect::Candidate, i64)> {
        let Some(doc) = self.get(id) else { return Vec::new() };
        let Some(cos) = doc.editor.as_ref().map(|e| &e.cos) else { return Vec::new() };
        let config = pdfcraft_render::RenderConfig { password: doc.password.as_deref().map(std::sync::Arc::from), ..Default::default() };
        let mut r = pdfcraft_render::PageRenderer::new(doc.bytes.clone(), config);
        let mut taken: Vec<String> = doc.form.iter().map(|f| f.name.clone()).collect();
        let all = doc.info.pages.len();
        let list: Vec<usize> = if pages.is_empty() { (0..all).collect() } else { pages.iter().copied().filter(|p| *p < all).collect() };
        let mut out = Vec::new();
        for page in list {
            let Some(info) = doc.info.pages.get(page) else { continue };
            let shapes = pdfcraft_forms::detect::page_shapes(cos, page);
            let existing: Vec<[f64; 4]> = doc.form.iter().flat_map(|f| f.widgets.iter()).filter(|w| w.page == Some(page)).map(|w| w.rect).collect();
            let (found, turn) = if shapes.boxes.is_empty() && shapes.rules.is_empty() && crate::scan_fields::is_scan(doc, page, info) {
                // Labels come from the page's own text. Words that only /ActualText names (a stamp
                // drawn as outlines) are no labels, and leave the scan to be read.
                let own = crate::ocr::own_text(&mut r, page).ok();
                self.detect_on_scan(id, &mut r, page, own.as_ref(), &existing, &taken)
            } else {
                let res =
                    r.render(pdfcraft_render::RenderRequest { page, kind: pdfcraft_render::RequestKind::Text, scale: 1.0, ..Default::default() });
                let words = res.text.map(|t| detection_words(&t, info)).unwrap_or_default();
                (pdfcraft_forms::detect::detect(&words, &shapes, &existing, &taken), 0)
            };
            for c in found {
                taken.push(c.name.clone());
                out.push((page, c, turn));
            }
        }
        out
    }

    /// Detect fields and add them, as one undoable step. Returns the new fields' names.
    pub fn auto_detect_fields(&mut self, id: DocId, pages: &[usize]) -> Result<Vec<String>, EditError> {
        let found = self.detect_fields_turned(id, pages);
        if found.is_empty() {
            return Ok(Vec::new());
        }
        let names = found.iter().map(|(_, c, _)| c.name.clone()).collect();
        let mut edits = Vec::with_capacity(found.len());
        for (page, c, turn) in found {
            let tall = if turn % 180 == 0 { c.rect[3] - c.rect[1] } else { c.rect[2] - c.rect[0] };
            let (kind, comb) = match c.kind {
                pdfcraft_forms::detect::Kind::Text => (pdfcraft_forms::NewField::Text { multiline: tall > 30.0 }, None),
                pdfcraft_forms::detect::Kind::CheckBox => (pdfcraft_forms::NewField::CheckBox, None),
                pdfcraft_forms::detect::Kind::Comb { cells } => (pdfcraft_forms::NewField::Text { multiline: false }, Some(cells)),
            };
            // The page already draws the line or box the field sits on, so the field gets no
            // border or fill of its own: an opaque fill would hide the printed form (#294, #2831).
            let mut props = FieldProps {
                appearance: Some(pdfcraft_forms::LookPatch { border: Some(None), fill: Some(None), ..Default::default() }),
                ..Default::default()
            };
            if turn != 0 {
                // A turned field keeps its place: the rectangle is already the one on the page.
                props.rotation = Some((0, turn));
                props.rect = Some((0, c.rect));
            }
            if let Some(cells) = comb {
                props.max_len = Some(Some(cells));
                props.flags = vec![(pdfcraft_forms::flags::COMB, true)];
            }
            edits.push(Edit::AddField { page, rect: c.rect, kind, name: Some(c.name.clone()) });
            edits.push(Edit::SetFieldProps { name: c.name, props: Box::new(props) });
        }
        self.apply(id, Edit::Batch { label: "Detect form fields".into(), edits })?;
        Ok(names)
    }
}

#[cfg(test)]
mod review_tests {
    use super::*;

    /// A click returns its own alert when the output waiting in the document is full, and the
    /// waiting output stays.
    #[test]
    fn a_click_returns_its_alert_when_the_waiting_output_is_full() {
        let mut s = Session::new();
        let pdf = pdfcraft_xfa::fixtures::shell(&pdfcraft_xfa::fixtures::scripted_template());
        let id = s.open("xfa.pdf", None, std::sync::Arc::new(pdf), None).unwrap();
        s.take_js_output(id);
        s.docs.iter_mut().find(|d| d.id == id).unwrap().js_output.alert(vec![Message::plain("waiting"); MAX_ALERTS]);
        let o = s.run_javascript(id, "", Some("hello")).unwrap();
        assert_eq!(o.alerts.iter().map(|a| a.text.as_str()).collect::<Vec<_>>(), ["Hello 2"]);
        let out = s.take_js_output(id);
        assert_eq!(out.alerts, vec![Message::plain("waiting"); MAX_ALERTS]);
    }

    /// With the console full and closed, an operation still gets its own lines. Output of an
    /// operation that fails joins the waiting output.
    #[test]
    fn output_limits_count_only_the_operations_own_output() {
        let mut s = Session::new();
        let pdf = pdfcraft_xfa::fixtures::shell(&pdfcraft_xfa::fixtures::scripted_template());
        let id = s.open("xfa.pdf", None, std::sync::Arc::new(pdf), None).unwrap();
        s.take_js_output(id);
        fn output(s: &mut Session, id: DocId) -> &mut JsOutput {
            &mut s.docs.iter_mut().find(|d| d.id == id).unwrap().js_output
        }
        output(&mut s, id).say(vec!["waiting".to_string(); MAX_CONSOLE_LINES + 1]);
        let waiting = output(&mut s, id).console.clone();
        assert!(waiting.last().unwrap().starts_with("more console lines were left out"));
        let ((), own) = s
            .with_own_js_output::<_, ()>(id, |s| {
                output(s, id).say(["mine".to_string()]);
                output(s, id).errors.push("own error".into());
                Ok(())
            })
            .unwrap();
        assert_eq!(own.console, ["mine"]);
        assert_eq!(own.errors, ["own error"]);
        assert_eq!(output(&mut s, id).console, waiting);
        assert!(output(&mut s, id).errors.is_empty());
        let failed = s.with_own_js_output::<(), _>(id, |s| {
            output(s, id).errors.push("failed edit".into());
            Err("no")
        });
        assert_eq!(failed.unwrap_err(), "no");
        let out = s.take_js_output(id);
        assert_eq!(out.console, waiting);
        assert_eq!(out.errors, ["failed edit"]);
    }

    /// A form of many calculated fields, each printing its own cap of console lines, keeps a
    /// bounded console: past the budget, lines are left out and one closing line says so.
    #[test]
    fn console_output_of_one_edit_is_bounded() {
        let mut out = JsOutput::default();
        let line = "x".repeat(4_096);
        let run = Outcome { console: vec![line; 1_000], alerts: vec![Message::plain("hi"); 100], ..Default::default() };
        for _ in 0..1_000 {
            out.absorb(&run);
        }
        let bytes: usize = out.console.iter().map(String::len).sum();
        assert!(bytes <= MAX_CONSOLE_BYTES + 256, "{bytes} bytes kept");
        assert!(out.console.len() <= MAX_CONSOLE_LINES + 1, "{} lines kept", out.console.len());
        assert!(out.console.last().unwrap().starts_with("more console lines were left out"));
        assert_eq!(out.console.iter().filter(|l| l.starts_with("more console lines")).count(), 1, "said once");
        assert_eq!(out.alerts.len(), MAX_ALERTS);
        let mut merged = JsOutput::default();
        merged.append(out);
        assert!(merged.console.len() <= MAX_CONSOLE_LINES + 1);
    }

    /// A long run of underscores (a form's blank) is read in one pass: each glyph is compared with
    /// the word so far without reading the word again.
    #[test]
    fn a_long_underscore_run_is_read_in_one_pass() {
        let n = 10_000;
        let glyph = |i: usize, t: &str| pdfcraft_render::TextGlyph {
            text: t.into(),
            rect: [i as f32, 0.0, i as f32 + 1.0, 10.0],
            quad: [[0.0; 2]; 4],
            direction: [1.0, 0.0],
        };
        let mut glyphs: Vec<_> = (0..n).map(|i| glyph(i, "_")).collect();
        glyphs.push(glyph(n, "x"));
        // Built by hand, not read from a page the renderer cut short, so the text is complete.
        let text = pdfcraft_render::PageText { line_of: vec![0; glyphs.len()], space_before: vec![false; glyphs.len()], glyphs, truncated: false };
        UNDERSCORE_CHARS_READ.with(|c| c.set(0));
        let words = words_with(&text, |x, y| [x, y]);
        assert_eq!(words.iter().map(|(w, _)| w.len()).collect::<Vec<_>>(), [n, 1]);
        let read = UNDERSCORE_CHARS_READ.with(std::cell::Cell::get);
        assert!(read <= 4 * n, "{read} characters read for {n} glyphs");
    }

    /// Review on #3985: merging two outputs reports a failing document script once, as one run
    /// does, while each field script error stays: told apart by where an error came from, so a
    /// field script that throws a document script's very words is still reported.
    #[test]
    fn merged_output_reports_a_document_script_error_once() {
        let doc = "document script 2: TypeError: not a callable function";
        let field = "ReferenceError: x is not defined";
        let run = |error: &str| {
            let mut out = JsOutput::default();
            out.absorb(&Outcome { error: Some(error.into()), doc_errors: vec![doc.into()], ..Outcome::default() });
            out
        };
        let mut out = run(field);
        out.append(run(field));
        assert_eq!(out.errors, [field, doc, field]);
        // CodeRabbit on #3985: a field script that throws the document script's text.
        out.append(run(doc));
        assert_eq!(out.errors, [field, doc, field, doc]);
        let alone = run(doc);
        assert_eq!(alone.errors, [doc, doc], "the field's error and the document script's");
        let count = |o: &JsOutput| o.errors.iter().filter(|e| *e == doc).count();
        let mut merged = run(field);
        merged.append(alone);
        assert_eq!(count(&merged), 2, "the field's copy stays; the document script's is listed once");
    }

    #[test]
    fn duplicate_field_names_diff_against_first_original() {
        let first = pdfcraft_js::FieldState::new("duplicate", pdfcraft_js::FieldType::Text, vec!["first".into()]);
        let mut second = first.clone();
        second.value = vec!["second".into()];
        second.display = pdfcraft_js::DISPLAY_HIDDEN;
        let before = vec![first.clone(), second.clone()];
        let formatted = std::collections::BTreeSet::new();
        assert!(changes(&before, std::slice::from_ref(&first), &formatted).is_empty());
        let actual = changes(&before, std::slice::from_ref(&second), &formatted);
        assert_eq!(
            actual,
            vec![FieldChange {
                name: "duplicate".into(),
                value: Some(second.value),
                display: Some(pdfcraft_js::DISPLAY_HIDDEN),
                ..Default::default()
            }]
        );
        let outcome = pdfcraft_js::run_shared(
            "event.value = getField('duplicate').value; getField('duplicate').value = 'updated';",
            &pdfcraft_js::Event::field("Calculate", "duplicate", ""),
            &pdfcraft_js::DocInfo::default(),
            std::sync::Arc::new(before.clone()),
            &[],
            Limits::default(),
        );
        assert_eq!(outcome.error, None);
        assert_eq!(outcome.value, "first");
        assert_eq!(outcome.changed.len(), 1);
        assert_eq!(
            changes(&before, &outcome.changed, &outcome.formatted),
            vec![FieldChange { name: "duplicate".into(), value: Some(vec!["updated".into()]), formatted: true, ..Default::default() }]
        );
        assert!(changes(&before, &[], &formatted).is_empty());
        let mut missing = first;
        missing.name = "missing".into();
        assert!(changes(&before, &[missing], &formatted).is_empty());
    }
}

#[cfg(test)]
mod caption_tests {
    use super::*;

    #[test]
    /// A setter matching widget zero still updates other widgets whose normal captions differ.
    fn setting_the_first_widgets_caption_still_emits_a_field_wide_change() {
        let mut button = pdfcraft_js::FieldState::new("go", pdfcraft_js::FieldType::Button, vec![]);
        button.caption = Some("First".into());
        button.caption_mixed = true;
        let before = vec![button];
        let outcome = pdfcraft_js::run(
            "getField('go').buttonSetCaption('First');",
            &pdfcraft_js::Event::field("Mouse Up", "go", ""),
            &pdfcraft_js::DocInfo { file_name: "buttons.pdf".into(), num_pages: 1, page: 0, info: vec![], xfa: false, ..Default::default() },
            &before,
            &[],
            Limits::default(),
        );
        assert_eq!(outcome.error, None);
        let changed = changes(&before, &outcome.changed, &outcome.formatted);
        assert_eq!(changed.len(), 1, "other widgets may have different captions");
        assert_eq!(changed[0].caption.as_deref(), Some("First"));
    }
}

/// The SOM path of the XFA click script button `target` runs, when it is a push button PdfCraft
/// generated from a laid-out XFA form's template.
fn xfa_click_som(doc: &crate::Document, cos: &pdfcraft_cos::Document, target: Option<&str>, target_id: Option<u64>) -> Option<String> {
    let t = target?;
    let tpl = doc.xfa_template.as_ref()?;
    let field = doc.form.iter().find(|f| f.name == t && target_id.is_none_or(|id| field_object_id(f.obj) == id))?;
    if field.kind != crate::FormFieldKind::PushButton {
        return None;
    }
    crate::xfa::clickable_som(cos, tpl, field)
}

/// What an XFA button click did, as a button script's outcome.
fn xfa_click_outcome(out: JsOutput) -> Outcome {
    Outcome { rc: true, alerts: out.alerts, console: out.console, requests: out.requests, error: out.errors.first().cloned(), ..Default::default() }
}

/// Stack for the thread an XFA button click runs on in the app: it lays the form out again, as
/// the app's main thread does for other edits.
#[cfg(not(target_arch = "wasm32"))]
const XFA_CLICK_STACK: usize = 8 << 20;

/// An XFA button click's edit, once its worker has run it ([`Session::start_javascript_target`]).
#[cfg(not(target_arch = "wasm32"))]
type XfaClick = std::sync::Arc<std::sync::Mutex<Option<(crate::session::BegunEdit, Result<(), EditError>)>>>;

/// A failed link action commits nothing: its field changes, requests and layer changes are
/// dropped (the realm put its timers back), its alerts, console lines and error kept (#2081).
fn drop_failed_link_effects(o: &mut Outcome) {
    if o.error.is_some() {
        o.changed.clear();
        o.formatted.clear();
        o.requests.clear();
        o.layers.clear();
    }
}

impl Session {
    /// A read-only document takes none of a link's field changes or resets, but its other
    /// requests (go to a page, say) still apply: the changes are dropped and, if there were any,
    /// the outcome says why, as an edit there would (#2081).
    fn keep_read_only_link_requests(&self, id: DocId, states: &[pdfcraft_js::FieldState], o: &mut Outcome) {
        let Some(doc) = self.get(id).filter(|d| d.editor.is_none()) else { return };
        let resets = o.requests.iter().any(|r| matches!(r, Request::Reset(_)));
        let edited = resets || !changes(states, &o.changed, &o.formatted).is_empty();
        o.changed.clear();
        o.formatted.clear();
        o.requests.retain(|r| !matches!(r, Request::Reset(_)));
        if edited && o.error.is_none() {
            o.error = Some(EditError::ReadOnly(doc.read_only_reason.clone().unwrap_or_default()).to_string());
        }
    }

    /// The job for link `index` (its raw annotation index) on page `page` (both 0-based) when
    /// its action is JavaScript: event "Link"/"Mouse Up" with the document as its target, on
    /// the link's page.
    fn link_job(
        &self,
        id: DocId,
        page: usize,
        index: usize,
    ) -> Result<(pdfcraft_js::session::Job, std::sync::Arc<Vec<pdfcraft_js::FieldState>>), EditError> {
        if self.js_off {
            return Err(EditError::Invalid("JavaScript is turned off (Preferences → JavaScript)".into()));
        }
        let doc = self.get(id).ok_or(EditError::NoDocument)?;
        let link = doc.info.links.iter().find(|l| l.page == page && l.index == index).ok_or_else(|| EditError::Invalid("link not found".into()))?;
        let pdfcraft_render::LinkTarget::JavaScript(script) = &link.target else {
            return Err(EditError::Invalid("the link has no JavaScript action".into()));
        };
        // A read-only document's links run too (#2081): a script that changes a field then fails
        // to commit, as an edit there does, while its requests (go to a page, say) still apply.
        let cos = match &doc.editor {
            Some(editor) => editor.cos.clone(),
            None => pdfcraft_cos::Document::open_with_password(doc.bytes.clone(), doc.password.as_deref())
                .map_err(|e| EditError::Invalid(e.to_string()))?,
        };
        let cos = &cos;
        let mut runner = JsRunner::new(cos, &doc.name, self.field_highlight);
        runner.doc.zoom = doc.js_zoom;
        runner.doc.page = page;
        // As a button's script: the document's layers, and the fields as page actions and timers
        // show them (#169).
        runner.doc.layers = crate::live_scripts::js_layers(&doc.info);
        let fields = pdfcraft_forms::fields(cos);
        let states = std::sync::Arc::new(fields.iter().map(|f| crate::live_scripts::live_state(doc, cos, f, &runner.doc)).collect::<Vec<_>>());
        let job = pdfcraft_js::session::Job {
            script: script.clone(),
            event: pdfcraft_js::Event { kind: "Link".into(), ..pdfcraft_js::Event::doc("Mouse Up") },
            doc: runner.doc,
            fields: states.clone(),
            doc_scripts: runner.doc_scripts,
            calculations: calculation_scripts(cos, &fields),
            timer: None,
        };
        Ok((job, states))
    }

    /// Run link `index` on page `page` (0-based; the index is the link's place in the page's
    /// annotations) in the document's script realm, answering its prompts from `answers` in
    /// order (none: cancelled). Field changes and `resetForm` are applied as one undoable step,
    /// unless the script failed: then nothing is committed and its requests are dropped. In a
    /// read-only document the requests apply and the changes are refused.
    pub fn run_link_javascript(&mut self, id: DocId, page: usize, index: usize, answers: &[Option<String>]) -> Result<Outcome, EditError> {
        let (job, states) = self.link_job(id, page, index)?;
        let runtime = self.get(id).ok_or(EditError::NoDocument)?.js_runtime.clone();
        let mut o = runtime.lock().map_err(|_| EditError::Invalid("document script runtime is unavailable".into()))?.run(job, answers);
        drop_failed_link_effects(&mut o);
        self.keep_read_only_link_requests(id, &states, &mut o);
        let discard = o.execution_refused && !o.realm_untouched;
        // A link's script has the document as its target, as a document script does.
        let result = self.apply_script_outcome(id, &states, o, false, may_change_pages(None, &[]));
        if discard || result.is_err() {
            self.invalidate_javascript(id);
        }
        result
    }
}

/// The local file `app.openDoc` names, resolved as a link to another PDF is
/// ([`crate::resolve_remote_document_path`], relative to the document `source`'s folder). No
/// file is touched. On Windows, Acrobat's device-independent `/C/dir/file.pdf` (and `/C:/…`)
/// reads as `C:/dir/file.pdf` (#2081).
pub fn resolve_javascript_document_path(source: Option<&std::path::Path>, raw: &str) -> Result<std::path::PathBuf, crate::RemoteDocumentPathError> {
    #[cfg(windows)]
    let normalized = {
        let b = raw.as_bytes();
        match (b.first(), b.get(1), b.get(2), b.get(3)) {
            (Some(b'/'), Some(d), Some(b'/'), _) if d.is_ascii_alphabetic() => raw.get(2..).map(|rest| format!("{}:{rest}", char::from(*d))),
            (Some(b'/'), Some(d), Some(b':'), Some(b'/')) if d.is_ascii_alphabetic() => raw.get(1..).map(str::to_string),
            _ => None,
        }
    };
    #[cfg(windows)]
    let raw = normalized.as_deref().unwrap_or(raw);
    crate::resolve_remote_document_path(source, raw)
}

#[cfg(not(target_arch = "wasm32"))]
pub struct PendingScript {
    pub id: DocId,
    /// A link action's: a failed one commits nothing.
    link: bool,
    generation: u64,
    runtime: Runtime,
    states: std::sync::Arc<Vec<pdfcraft_js::FieldState>>,
    /// Whether the script may add or show pages from templates ([`may_change_pages`]).
    may_change_pages: bool,
    pub receiver: std::sync::mpsc::Receiver<pdfcraft_js::interaction::InteractiveEvent>,
    /// An XFA button click: its edit, filled in by its worker before it completes.
    xfa: Option<XfaClick>,
}
#[cfg(not(target_arch = "wasm32"))]
impl PendingScript {
    /// Whether this is an XFA button's click ([`Session::start_javascript_target`]). It reads
    /// no view state (zoom, page) the way an AcroForm script does, and its own limits bound it.
    pub fn is_xfa(&self) -> bool {
        self.xfa.is_some()
    }
}
#[cfg(not(target_arch = "wasm32"))]
impl Session {
    /// Check document identity/generation and the JavaScript preference before accepting a worker completion.
    pub fn script_pending_current(&self, p: &PendingScript) -> bool {
        !self.js_off && self.get(p.id).is_some_and(|d| d.generation == p.generation && std::sync::Arc::ptr_eq(&d.js_runtime, &p.runtime))
    }
    /// Capture the current fields/view and start a native script without blocking the caller on its prompts.
    pub fn start_javascript(&mut self, id: DocId, script: &str, target: Option<&str>) -> Result<PendingScript, EditError> {
        self.start_javascript_target(id, script, target, None)
    }
    /// Start an asynchronous button event retaining the clicked field's exact identity.
    pub fn start_javascript_target(
        &mut self,
        id: DocId,
        script: &str,
        target: Option<&str>,
        target_id: Option<u64>,
    ) -> Result<PendingScript, EditError> {
        if self.js_off {
            return Err(EditError::Invalid("JavaScript is disabled".into()));
        }
        let doc = self.get(id).ok_or(EditError::NoDocument)?;
        let cos = &doc.editor.as_ref().ok_or_else(|| EditError::ReadOnly(doc.read_only_reason.clone().unwrap_or_default()))?.cos;
        let fields = pdfcraft_forms::fields(cos);
        validate_script_target(target, target_id, &fields)?;
        if let Some(som) = xfa_click_som(doc, cos, target, target_id) {
            return self.start_xfa_click(id, som);
        }
        let mut runner = JsRunner::new(cos, &doc.name, self.field_highlight);
        runner.doc.zoom = doc.js_zoom;
        runner.doc.page = doc.js_page;
        runner.doc.layers = crate::live_scripts::js_layers(&doc.info);
        let states = std::sync::Arc::new(fields.iter().map(|f| crate::live_scripts::live_state(doc, cos, f, &runner.doc)).collect::<Vec<_>>());
        let job = pdfcraft_js::session::Job {
            script: script.into(),
            event: target.map_or_else(
                || pdfcraft_js::Event::doc("Console"),
                |t| pdfcraft_js::Event { will_commit: false, target_id, ..pdfcraft_js::Event::field("Mouse Up", t, "") },
            ),
            doc: runner.doc,
            fields: states.clone(),
            doc_scripts: runner.doc_scripts,
            calculations: calculation_scripts(cos, &fields),
            timer: None,
        };
        let receiver =
            doc.js_runtime.lock().map_err(|_| EditError::Invalid("script runtime unavailable".into()))?.start(job).map_err(EditError::Invalid)?;
        let may_change_pages = may_change_pages(target, &fields);
        Ok(PendingScript {
            id,
            link: false,
            generation: doc.generation,
            runtime: doc.js_runtime.clone(),
            states,
            may_change_pages,
            receiver,
            xfa: None,
        })
    }

    /// Start XFA button `som`'s click on a worker, so the app goes on drawing while it runs and
    /// can ask its message boxes' questions: each comes through the pending script's receiver
    /// as a prompt, and the script waits for the answer with its clock stopped. Once the worker
    /// is done, [`Session::finish_javascript`] keeps the click as one undo step, as
    /// [`Session::apply`] would, unless the document changed meanwhile.
    fn start_xfa_click(&mut self, id: DocId, som: String) -> Result<PendingScript, EditError> {
        let (prompts, receiver) = std::sync::mpsc::channel();
        self.xfa_answers = Some(crate::xfa::XfaAnswers { prompts: Some(prompts.clone()), ..Default::default() });
        let begun = self.begin_edit(id, Edit::XfaEvent { som, activity: "click".into() });
        // Not taken when the edit stopped before it began.
        self.xfa_answers = None;
        let begun = begun?;
        let doc = self.get(id).ok_or(EditError::NoDocument)?;
        let click: XfaClick = Default::default();
        let pending = PendingScript {
            id,
            link: false,
            generation: doc.generation,
            runtime: doc.js_runtime.clone(),
            states: Default::default(),
            // Its edit is kept as an undo step of its own (`finish_javascript`), never applied as a
            // script outcome, so it adds no pages from templates.
            may_change_pages: false,
            receiver,
            xfa: Some(click.clone()),
        };
        let Some(mut begun) = begun else {
            // Nothing to run: done at once.
            let _ = prompts.send(InteractiveEvent::Complete(Outcome::default()));
            return Ok(pending);
        };
        let ran_away = std::sync::Arc::clone(&doc.xfa_ran_away);
        std::thread::Builder::new()
            .name("pdfcraft-xfa-click".into())
            .stack_size(XFA_CLICK_STACK)
            .spawn(move || {
                let checked = crate::session::run_checked_edit(&mut begun.next, &begun.edit, &mut begun.cx);
                if begun.cx.xfa_ran_away {
                    ran_away.store(true, std::sync::atomic::Ordering::Relaxed);
                }
                // A poisoned lock only means a panic elsewhere while it was held: the slot is still ours.
                *click.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some((begun, checked));
                // The app may have stopped waiting: then nobody takes the click.
                let _ = prompts.send(InteractiveEvent::Complete(Outcome::default()));
            })
            .map_err(|e| EditError::Invalid(format!("the form script could not start: {e}")))?;
        Ok(pending)
    }
    /// Start link `index` on page `page` as [`Session::run_link_javascript`] runs it, without
    /// blocking on its prompts; [`Session::finish_javascript`] commits nothing if it failed.
    pub fn start_link_javascript(&mut self, id: DocId, page: usize, index: usize) -> Result<PendingScript, EditError> {
        let (job, states) = self.link_job(id, page, index)?;
        let doc = self.get(id).ok_or(EditError::NoDocument)?;
        let receiver =
            doc.js_runtime.lock().map_err(|_| EditError::Invalid("script runtime unavailable".into()))?.start(job).map_err(EditError::Invalid)?;
        // A link's script has the document as its target, as a document script does.
        let may_change_pages = may_change_pages(None, &[]);
        Ok(PendingScript {
            id,
            link: true,
            generation: doc.generation,
            runtime: doc.js_runtime.clone(),
            states,
            may_change_pages,
            receiver,
            xfa: None,
        })
    }
    /// Discard only the captured runtime, preserving a newer realm created by an intervening edit.
    pub fn discard_javascript(&mut self, p: &PendingScript) {
        // An XFA click's worker holds no realm: what it did is dropped with the pending script.
        if p.xfa.is_some() {
            return;
        }
        if let Some(doc) = self.docs.iter_mut().find(|d| d.id == p.id)
            && std::sync::Arc::ptr_eq(&doc.js_runtime, &p.runtime)
        {
            replace_runtime(&mut doc.js_runtime);
        }
    }
    /// Discard a timed-out invocation and retain the worker slot until its thread exits.
    pub fn timeout_javascript(&mut self, p: PendingScript) {
        // An XFA click's scripts are bounded on its worker; what it did is dropped.
        if p.xfa.is_some() {
            return;
        }
        if self.script_pending_current(&p)
            && let Ok(mut runtime) = p.runtime.lock()
        {
            runtime.retire_timed_out_worker();
        } else {
            self.discard_javascript(&p);
        }
    }

    /// Apply a current worker result, or discard it and reset the realm when the document changed.
    pub fn finish_javascript(&mut self, p: PendingScript, mut out: Outcome) -> Result<Outcome, EditError> {
        if let Some(click) = &p.xfa {
            if !self.script_pending_current(&p) {
                return Err(EditError::Invalid("document changed while the script was running".into()));
            }
            let ran = click.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
            let Some((begun, checked)) = ran else { return Ok(Outcome { rc: true, ..Default::default() }) };
            let ran_away = begun.cx.xfa_ran_away;
            let ((), out) = self.with_own_js_output(p.id, |s| s.finish_edit(p.id, begun, checked).map(|_| ()))?;
            // Kept, a click that ran away turned the scripts off itself: not again. A flag another
            // click set (one this commit makes stale) stays for the next edit.
            if ran_away && let Some(d) = self.get(p.id) {
                d.xfa_ran_away.store(false, std::sync::atomic::Ordering::Relaxed);
            }
            return Ok(xfa_click_outcome(out));
        }
        if p.link {
            drop_failed_link_effects(&mut out);
        }
        if !self.script_pending_current(&p) {
            self.discard_javascript(&p);
            return Err(EditError::Invalid("document changed while the script was running".into()));
        }
        p.runtime.lock().map_err(|_| EditError::Invalid("script runtime unavailable".into()))?.acknowledge_completion();
        if p.link {
            self.keep_read_only_link_requests(p.id, &p.states, &mut out);
        }
        let discard = out.execution_refused && !out.realm_untouched;
        let result = self.apply_script_outcome(p.id, &p.states, out, false, p.may_change_pages);
        if discard || result.is_err() {
            self.invalidate_javascript(p.id);
        }
        result
    }
}
pub use pdfcraft_js::interaction::{InteractiveEvent, MenuItem, Prompt};
impl Session {
    /// Supply current viewer state for script getters, clamping invalid zoom to the supported range.
    pub fn set_javascript_view(&mut self, id: DocId, zoom: f64, highlight: bool, page: usize) {
        self.set_field_highlight(highlight);
        if let Some(doc) = self.docs.iter_mut().find(|d| d.id == id) {
            doc.js_zoom = if zoom.is_finite() { zoom.clamp(1.0, 6400.0) } else { 100.0 };

            doc.js_page = page;
        }
    }
}

impl Session {
    /// Release this document runtime after cancellation or lifecycle changes; the next event initializes anew.
    pub fn invalidate_javascript(&mut self, id: DocId) {
        if let Some(doc) = self.docs.iter_mut().find(|d| d.id == id) {
            replace_runtime(&mut doc.js_runtime);
        }
    }
}

#[cfg(test)]
thread_local! {
    /// Page-tree snapshots and calculation-plan builds performed on this test thread.
    static SNAPSHOT_WORK: std::cell::Cell<(usize,usize)> = const { std::cell::Cell::new((0,0)) };
}

#[cfg(test)]
mod snapshot_review_tests {
    use super::*;

    #[test]
    fn document_actions_use_the_document_realm_and_obey_javascript_setting() {
        let mut session = Session::new();
        let bytes = session.create_blank(200.0, 300.0, 1).unwrap();
        let first = session.open("first.pdf", None, bytes.clone(), None).unwrap();
        let second = session.open("second.pdf", None, bytes, None).unwrap();
        session.run_javascript(first, "var counter = 4;", None).unwrap();

        for (event, name) in
            [(DocumentScriptEvent::CatalogOpen, "Open"), (DocumentScriptEvent::WillSave, "WillSave"), (DocumentScriptEvent::WillPrint, "WillPrint")]
        {
            let result = session.run_document_script_event(first, event, "[event.name,counter].join('/');").unwrap();
            assert_eq!(result.result, Some(format!("{name}/4")));
        }
        let result = session.run_document_script_event(second, DocumentScriptEvent::WillSave, "typeof counter;").unwrap();
        assert_eq!(result.result.as_deref(), Some("undefined"));
        session.set_javascript(false);
        assert!(session.run_document_script_event(first, DocumentScriptEvent::WillPrint, "counter++;").is_err());
    }

    /// The console shows this text as monospace: it must use the arrow the UI note uses.
    #[test]
    fn the_javascript_off_message_uses_the_console_arrow() {
        let mut session = Session::new();
        let bytes = session.create_blank(200.0, 300.0, 1).unwrap();
        let id = session.open("off.pdf", None, bytes, None).unwrap();
        session.set_javascript(false);
        let err = session.run_javascript(id, "1 + 1;", None).unwrap_err();
        let EditError::Invalid(msg) = err else { panic!("expected Invalid, got {err:?}") };
        assert_eq!(msg, "JavaScript is turned off (Preferences → JavaScript)");
    }

    /// Real page/info edits and completed Save As refresh metadata without losing script state.
    #[test]
    fn retained_document_metadata_tracks_edits_undo_and_save_as() {
        let mut session = Session::new();
        let bytes = session.create_blank(200.0, 300.0, 1).unwrap();
        let id = session.open("before.pdf", None, bytes, None).unwrap();
        assert_eq!(session.run_javascript(id, "var retained=41;numPages;", None).unwrap().result.as_deref(), Some("1"));
        session.apply(id, Edit::InsertBlankPage { at: 1, width: 200.0, height: 300.0 }).unwrap();
        session.apply(id, Edit::SetInfo { key: "Title".into(), value: "After".into() }).unwrap();
        let out = session.run_javascript(id, "[numPages,info.title,retained].join('/');", None).unwrap();
        assert_eq!(out.result.as_deref(), Some("2/After/41"));
        session.undo(id).unwrap();
        assert_eq!(session.run_javascript(id, "typeof info.title;", None).unwrap().result.as_deref(), Some("undefined"));
        session.redo(id).unwrap();
        let saved = session.save_bytes(id).unwrap();
        session.mark_saved(id, saved, Some("after.pdf".into())).unwrap();
        assert_eq!(
            session.run_javascript(id, "[documentFileName,numPages,info.title,retained].join('/');", None).unwrap().result.as_deref(),
            Some("after.pdf/2/After/41")
        );
        session.apply(id, Edit::DeletePages { pages: vec![1] }).unwrap();
        assert_eq!(session.run_javascript(id, "[numPages,retained].join('/');", None).unwrap().result.as_deref(), Some("1/41"));
        session.undo(id).unwrap();
        assert_eq!(session.run_javascript(id, "numPages;", None).unwrap().result.as_deref(), Some("2"));
        session.redo(id).unwrap();
        assert_eq!(session.run_javascript(id, "numPages;", None).unwrap().result.as_deref(), Some("1"));
    }

    /// A batch child that changes page structure or calculation sources invalidates cached plans.
    #[test]
    fn batch_children_refresh_geometry_metadata_and_calculation_sources() {
        let mut session = Session::new();
        let bytes = session.create_blank(200.0, 300.0, 1).unwrap();
        let id = session.open("batch.pdf", None, bytes, None).unwrap();
        for (i, name) in ["input", "total", "seen"].into_iter().enumerate() {
            session
                .apply(
                    id,
                    Edit::AddField {
                        page: 0,
                        rect: [20.0, 20.0 + i as f64 * 40.0, 120.0, 40.0 + i as f64 * 40.0],
                        kind: crate::NewField::Text { multiline: false },
                        name: Some(name.into()),
                    },
                )
                .unwrap();
        }
        session.apply(id, Edit::SetFieldValue { name: "input".into(), value: crate::FieldValue::Text("2".into()) }).unwrap();
        session
            .apply(
                id,
                Edit::SetFieldScript {
                    name: "total".into(),
                    event: "calculate".into(),
                    script: Some("event.value=Number(getField('input').value)+1;".into()),
                },
            )
            .unwrap();
        session
            .apply(
                id,
                Edit::SetFieldScript {
                    name: "input".into(),
                    event: "validate".into(),
                    script: Some("calculateNow();getField('seen').value=numPages+'/'+getField('total').value;".into()),
                },
            )
            .unwrap();
        session
            .apply(
                id,
                Edit::Batch {
                    label: "Structural batch".into(),
                    edits: vec![
                        Edit::SetFieldValue { name: "input".into(), value: crate::FieldValue::Text("3".into()) },
                        Edit::InsertBlankPage { at: 1, width: 200.0, height: 300.0 },
                        Edit::SetFieldScript {
                            name: "total".into(),
                            event: "calculate".into(),
                            script: Some("event.value=Number(getField('input').value)+10;".into()),
                        },
                        Edit::SetFieldValue { name: "input".into(), value: crate::FieldValue::Text("4".into()) },
                    ],
                },
            )
            .unwrap();
        let out = session.run_javascript(id, "getField('seen').value;", None).unwrap();
        assert_eq!(out.error, None);
        assert_eq!(out.result.as_deref(), Some("2/13"));
    }

    #[test]
    fn callback_field_cache_keeps_live_values_and_uses_object_identity() {
        let mut session = Session::new();
        let bytes = session.create_blank(200.0, 300.0, 1).unwrap();
        let id = session.open("cache.pdf", None, bytes, None).unwrap();
        for (name, rect) in [("first", [20.0, 20.0, 100.0, 40.0]), ("second", [20.0, 60.0, 100.0, 80.0])] {
            session.apply(id, Edit::AddField { page: 0, rect, kind: crate::NewField::Text { multiline: false }, name: Some(name.into()) }).unwrap();
        }

        let cos = &session.get(id).unwrap().editor.as_ref().unwrap().cos;
        let mut fields = pdfcraft_forms::fields(cos);
        fields[1].name = fields[0].name.clone();
        let mut runner = JsRunner::new(cos, "cache.pdf", false);
        let initial = runner.callback_fields(cos, &fields);
        assert_ne!(initial[0].object_id, initial[1].object_id);
        assert_ne!(initial[0].rect, initial[1].rect);
        fields[0].value = vec!["fresh".into()];
        let updated = runner.callback_fields(cos, &fields);
        assert_eq!(updated[0].value, ["fresh"]);
        assert_eq!(updated[1].value, initial[1].value);
        assert_eq!(runner.snapshot_fields.len(), 2);

        fields[0].widgets[0].rect = [20.0, 100.0, 100.0, 120.0];
        runner.invalidate_field_snapshots();
        let moved = runner.callback_fields(cos, &fields[..1]);
        assert_ne!(moved[0].rect, updated[0].rect);
        assert_eq!(runner.snapshot_fields.len(), 1);
    }

    /// A callback reuses the previous callback's snapshot, patching only values that changed,
    /// and a snapshot a caller still holds is never changed under it.
    #[test]
    fn callback_snapshots_are_patched_in_place_and_copied_only_when_shared() {
        let mut session = Session::new();
        let bytes = session.create_blank(200.0, 300.0, 1).unwrap();
        let id = session.open("patch.pdf", None, bytes, None).unwrap();
        for (name, rect) in [("first", [20.0, 20.0, 100.0, 40.0]), ("second", [20.0, 60.0, 100.0, 80.0])] {
            session.apply(id, Edit::AddField { page: 0, rect, kind: crate::NewField::Text { multiline: false }, name: Some(name.into()) }).unwrap();
        }
        let cos = &session.get(id).unwrap().editor.as_ref().unwrap().cos;
        let mut fields = pdfcraft_forms::fields(cos);
        let mut runner = JsRunner::new(cos, "patch.pdf", false);
        let first = runner.callback_fields(cos, &fields);
        let first_ptr = std::sync::Arc::as_ptr(&first);
        drop(first);
        // Nothing changed: the same snapshot comes back.
        let same = runner.callback_fields(cos, &fields);
        assert_eq!(std::sync::Arc::as_ptr(&same), first_ptr);
        drop(same);
        // A value changed and no one else holds the snapshot: it is patched in place.
        fields[1].value = vec!["7".into()];
        let patched = runner.callback_fields(cos, &fields);
        assert_eq!(std::sync::Arc::as_ptr(&patched), first_ptr);
        assert_eq!(patched[1].value, ["7"]);
        // A held snapshot keeps its values; the next callback gets a copy.
        fields[0].value = vec!["held".into()];
        let copied = runner.callback_fields(cos, &fields);
        assert_eq!(patched[0].value, Vec::<String>::new());
        assert_eq!(copied[0].value, ["held"]);
        assert_eq!(copied[1].value, ["7"]);
        // Instance tokens are stamped before dispatch, so the worker does not copy it again.
        assert!(copied.iter().all(|f| f.instance_id != 0));
    }

    /// Operation counts, rather than wall time, pin the absence of per-field tree/plan walks.
    #[test]
    fn field_events_reuse_page_geometry_and_calculation_plans() {
        let mut session = Session::new();
        let bytes = session.create_blank(600.0, 800.0, 4).unwrap();
        let id = session.open("synthetic.pdf", None, bytes, None).unwrap();
        for i in 0..12 {
            session
                .apply(
                    id,
                    Edit::AddField {
                        page: i % 4,
                        rect: [20.0, 20.0, 100.0, 40.0],
                        kind: crate::NewField::Text { multiline: false },
                        name: Some(format!("f{i}")),
                    },
                )
                .unwrap();
        }
        let cos = &session.get(id).unwrap().editor.as_ref().unwrap().cos;
        let mut fields = pdfcraft_forms::fields(cos);
        fields[1].actions.scripts.calculate = Some("event.value=Number(getField('f0').value)+1;".into());
        SNAPSHOT_WORK.with(|c| c.set((0, 0)));
        let mut runner = JsRunner::new(cos, "synthetic.pdf", false);
        for i in 0..8 {
            fields[0].value = vec![i.to_string()];
            let out = runner.run(FieldEvent::Calculate, "calculateNow();event.value=getField('f1').value;", &fields[1], "", &fields, cos);
            assert_eq!(out.value, (i + 1).to_string());
            assert!(runner.output.errors.is_empty(), "{:?}", runner.output.errors);
        }
        let work = SNAPSHOT_WORK.with(std::cell::Cell::get);
        eprintln!("geometry snapshots={}, calculation plan builds={}", work.0, work.1);
        assert_eq!(work, (1, 1), "one geometry snapshot and one calculation plan per runner");
    }
}

#[cfg(test)]
mod reset_budget_review_tests {
    use super::*;
    fn state(name: String) -> pdfcraft_js::FieldState {
        pdfcraft_js::FieldState::new(name, pdfcraft_js::FieldType::Text, Vec::new())
    }
    #[test]
    fn reset_budget_accepts_one_selected_field_in_a_large_form() {
        let states: Vec<_> = (0..1000).map(|i| state(format!("parent.field_{i:04}"))).collect();
        assert!(validate_reset_work(&[], &states, &[Request::Reset(vec!["parent.field_0001".into()])]).is_ok());
        assert!(validate_reset_work(&[], &states, &[Request::Reset(vec!["parent".into()])]).is_err());
    }

    #[test]
    fn reset_budget_charges_expanded_descendants() {
        let states: Vec<_> = (0..3000).map(|i| state(format!("parent.{i}"))).collect();
        assert!(validate_reset_work(&[], &states, &[Request::Reset(vec!["parent".into()])]).is_err());
        assert!(validate_reset_work(&[], &states, &[Request::Reset(Vec::new())]).is_ok());
    }
    #[test]
    fn reset_budget_charges_shared_prefix_comparisons() {
        let prefix = "p".repeat(4096);
        let states: Vec<_> = (0..128).map(|i| state(format!("{prefix}.{i}"))).collect();
        let names = (0..128).map(|i| format!("{prefix}.missing{i}")).collect();
        assert!(validate_reset_work(&[], &states, &[Request::Reset(names)]).is_err());
    }
    #[test]
    fn reset_budget_charges_full_form_name_copies() {
        let states = vec![state("n".repeat(140_000))];
        let resets = vec![Request::Reset(Vec::new()); 64];
        assert!(validate_reset_work(&[], &states, &resets).is_err());
        assert!(validate_reset_work(&[], &states, &[Request::Reset(Vec::new())]).is_ok());
    }
}

#[cfg(test)]
mod widget_budget_review_tests {
    use super::*;
    #[test]
    fn reset_budget_charges_all_widgets() {
        let widget = pdfcraft_forms::Widget {
            obj: pdfcraft_cos::ObjRef { num: 1, generation: 0 },
            page: None,
            rect: [0.0; 4],
            on_state: None,
            state: None,
            tab: 0,
            locked: false,
            hidden: false,
            read_only: false,
            rotation: 0,
            caption: None,
            mouse_up_script: None,
            mouse_down: false,
            list: None,
            round: false,
        };
        let mut field = Field {
            name: "x".into(),
            obj: widget.obj,
            kind: FieldKind::Text,
            value: vec![],
            default: vec![],
            flags: 0,
            max_len: None,
            options: vec![],
            da: String::new(),
            quadding: 0,
            tooltip: None,
            selected: vec![],
            single_value_is_array: false,
            widgets: vec![widget; 140_000],
            actions: Default::default(),
            button: None,
        };
        let resets = vec![Request::Reset(Vec::new()); 64];
        assert!(validate_reset_work(std::slice::from_ref(&field), &[], &resets).is_err());
        field.widgets.truncate(1);
        assert!(validate_reset_work(&[field], &[], &resets).is_ok());
    }
}

#[cfg(test)]
mod icon_mixed_review_tests {
    use super::*;
    /// Mixed widgets need a field-wide icon delta even when the first icon is already correct.
    #[test]
    fn mixed_icons_emit_only_after_an_explicit_setter() {
        for icon in [None, Some(7)] {
            let mut before = pdfcraft_js::FieldState::new("go", pdfcraft_js::FieldType::Button, vec![]);
            before.icon = icon;
            before.icon_mixed = true;
            let fields = vec![before.clone()];
            let script =
                if icon.is_some() { "getField('go').buttonSetIcon(getField('go').buttonGetIcon());" } else { "getField('go').buttonSetIcon(null);" };
            let out = pdfcraft_js::run(
                script,
                &pdfcraft_js::Event::doc("Test"),
                &pdfcraft_js::DocInfo::default(),
                &fields,
                &[],
                pdfcraft_js::Limits::default(),
            );
            assert_eq!(out.error, None);
            assert_eq!(changes(&[before.clone()], &out.changed, &out.formatted)[0].icon, Some(icon));
            assert!(changes(&[before.clone()], &[before], &Default::default()).is_empty());
        }
    }
}
