use super::{HashSet, Message};

/// What kind of template object a node is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum XfaKind {
    /// `xfa.form` itself.
    Form,
    Subform,
    Field,
    ExclGroup,
    Draw,
    Area,
}

impl XfaKind {
    pub(crate) fn class_name(self) -> &'static str {
        match self {
            XfaKind::Form => "form",
            XfaKind::Subform => "subform",
            XfaKind::Field => "field",
            XfaKind::ExclGroup => "exclGroup",
            XfaKind::Draw => "draw",
            XfaKind::Area => "area",
        }
    }
}

/// One object of the form, as the caller snapshots it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct XfaNode {
    pub name: String,
    /// The SOM expression naming this instance (`form[0].head[0].familyName[0]`).
    pub som: String,
    pub kind: Option<XfaKind>,
    /// Fields: the raw value (ISO dates, on values for buttons); empty when null.
    pub value: String,
    /// Numeric fields give numbers to scripts.
    pub numeric: bool,
    /// `visible`, `invisible`, `hidden` or `inactive`.
    pub presence: String,
    /// `open`, `readOnly`, `protected` or `nonInteractive`.
    pub access: String,
    /// Subforms: may have several instances (`occur max` other than 1).
    pub repeatable: bool,
    pub occur_min: usize,
    pub occur_max: Option<usize>,
    /// The number in this object's SOM path: its place among the same-named objects of its SOM
    /// scope (which runs through unnamed subforms and areas, XFA 3.3 pp. 94-95).
    pub index: usize,
    pub children: Vec<XfaNode>,
    /// Fields: the value shown in the field's display picture, what `formattedValue` reads;
    /// `None` when the picture doesn't change it (the raw value is read then).
    pub formatted: Option<String>,
    /// The template's attributes and property elements of the object (border, ui, validate, …),
    /// shared: snapshots taken for each script point at the same tree.
    pub props: std::sync::Arc<super::XfaProps>,
    /// The template's tree [`Self::props`] was made from, before the changes the form keeps for
    /// this instance; `None` when there are none (`props` is the template's own). An instance
    /// an instance manager adds starts from it: a new instance is a copy of the template's
    /// object (XFA 3.3, "Instance Manager", p. 353), never of another instance's changes.
    pub template_props: Option<std::sync::Arc<super::XfaProps>>,
    /// The property changes the form already keeps for this instance, by key (`path@attr`, the
    /// path alone for a text, `=` before a copy of a drawn edge or corner), sorted: a write
    /// counts against the form's limit on changes to one object
    /// ([`super::props::MAX_CHANGES_PER_OBJECT`]) unless its key is here already.
    pub changed: std::sync::Arc<[String]>,
}

/// The event a script runs for.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct XfaEvent {
    /// `click`, `calculate`, `validate`, `initialize`, `change`, `exit`, …
    pub activity: String,
    /// The SOM of `this`.
    pub target: String,
    pub new_text: String,
    pub prev_text: String,
    /// Answers to the script's message boxes, in order: each `xfa.host.messageBox`,
    /// `$host.messageBox` or `app.alert` takes the next (`None`: closed without picking a
    /// button), checked against its buttons by [`crate::MessageButtons::reply`]. Past the end,
    /// a message asks the user when the viewer can ask ([`crate::xfa_session::XfaSession::with_prompts`]),
    /// and otherwise gets its buttons' safe default.
    pub answers: Vec<Option<String>>,
}

impl XfaEvent {
    /// Both form:ready and layout:ready have the script-visible name `ready`. The internal
    /// `layoutReady` activity still distinguishes their dispatch paths.
    pub(crate) fn script_name(&self) -> &str {
        if self.activity == "layoutReady" { "ready" } else { &self.activity }
    }
}

/// About the document.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct XfaDoc {
    pub file_name: String,
    /// The current page, 0-based.
    pub page: usize,
    pub page_count: usize,
    /// Whether the viewer highlights form fields (`app.runtimeHighlight`).
    pub highlight: bool,
    /// The SOM paths the form keeps no property change at.
    pub unkept: UnkeptSoms,
}

/// Which SOM paths the form keeps no property change at, as whoever keeps the form tells it
/// (the engine, from the template: `pdfcraft_xfa::SomPaths::made_once`). The form keeps
/// property changes for the objects its template makes once: not for one inside a subform that
/// may repeat or a page area, nor at a path several objects have (one kept there would reach
/// every object there). A script's write to an object at such a path is refused, and read back
/// as it was. Told by the form's keeper rather than counted among the objects a script sees:
/// both then give one answer for every path, whatever instances a script adds or removes. The
/// default keeps changes at every path.
#[derive(Clone, Default)]
pub struct UnkeptSoms(Option<std::sync::Arc<UnkeptTest>>);

/// Whether the form keeps no property change at the SOM path given.
type UnkeptTest = dyn Fn(&str) -> bool + Send + Sync;

impl UnkeptSoms {
    /// `unkept` tells whether the form keeps no property change at the SOM path it is given.
    /// It is asked on the thread scripts run on, for each property write.
    pub fn new(unkept: impl Fn(&str) -> bool + Send + Sync + 'static) -> UnkeptSoms {
        UnkeptSoms(Some(std::sync::Arc::new(unkept)))
    }

    /// Whether the form keeps no property change at `som`.
    pub(crate) fn has(&self, som: &str) -> bool {
        self.0.as_ref().is_some_and(|unkept| unkept(som))
    }
}

impl std::fmt::Debug for UnkeptSoms {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() { "UnkeptSoms(..)" } else { "UnkeptSoms(None)" })
    }
}

/// Equal when both ask the same function, or neither asks one.
impl PartialEq for UnkeptSoms {
    fn eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (None, None) => true,
            (Some(a), Some(b)) => std::sync::Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}

/// Something a script changed or asked for.
#[derive(Clone, Debug, PartialEq)]
pub enum XfaEffect {
    SetValue {
        som: String,
        value: String,
    },
    SetPresence {
        som: String,
        presence: String,
    },
    SetAccess {
        som: String,
        access: String,
    },
    /// A new instance of a repeating subform, named by its own SOM (`…row[3]`).
    AddInstance {
        som: String,
    },
    /// The instance at this SOM is removed.
    RemoveInstance {
        som: String,
    },
    /// `xfa.host.messageBox(…)`, or `app.alert(…)` in an XFA form's script.
    MessageBox(Message),
    /// `xfa.host.resetData()`: the named fields, or every field when empty.
    ResetData(Vec<String>),
    /// `event.target.exportDataObject(…)`: the attached file `name`, to open or to save.
    OpenAttachment {
        name: String,
        open: bool,
    },
    /// `app.execMenuItem("ShowHide…")`: show or hide a side panel.
    ShowPanel(crate::Panel),
    Print,
    SaveAs,
    LaunchUrl(String),
    SetFocus(String),
    Beep,
    /// `xfa.form.recalculate(true)`.
    Recalculate,
    /// `xfa.form.remerge()`, `xfa.layout.relayout()`.
    Relayout,
    /// `app.runtimeHighlight = on`.
    Highlight(bool),
    /// A property of the object at `som` set (XFA 3.3 ch. 3, "Properties vs. Children",
    /// p. 78): attribute `attr` (`None`: the text) of the property at `path`, its steps from
    /// the object as `tag#occurrence` (`border#0/fill#0/color#0`), to `value`.
    SetProperty {
        som: String,
        path: String,
        attr: Option<String>,
        value: String,
        /// A value the host copied from the edge or corner drawn on a side when a script
        /// reached one the border doesn't list, not one the script wrote: kept apart from
        /// writes, and not counted as a change.
        copied: bool,
    },
}

/// A property change an earlier script of the same event made ([`XfaEffect::SetProperty`]),
/// handed to the next script with the form it was given, so the form needn't be copied again
/// for it (see [`crate::xfa_session::Script::props`]).
#[derive(Clone, Debug, PartialEq)]
pub struct XfaPropSet {
    pub som: String,
    pub path: String,
    pub attr: Option<String>,
    pub value: String,
    /// A value copied from a drawn edge or corner ([`XfaEffect::SetProperty`]'s `copied`): the
    /// form keeps it under a key of its own.
    pub copied: bool,
}

/// The form a script runs on: the copy the caller holds, and the property changes earlier
/// scripts of the event made since that copy was made ([`XfaPropSet`]).
pub(crate) type FormCopy<'a> = (std::sync::Arc<XfaNode>, &'a [XfaPropSet]);

/// What running a script did.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct XfaOutcome {
    pub effects: Vec<XfaEffect>,
    pub console: Vec<String>,
    /// The script's error, if it failed.
    pub error: Option<String>,
    /// The script's completion value (a calculate script's result; a validate script's verdict).
    pub result: Option<String>,
    /// The completion value as a boolean, when it was one.
    pub result_bool: Option<bool>,
    /// Limits the script ran into (too many effects, message boxes or console lines): what
    /// was left out, for the caller to report.
    pub notes: Vec<String>,
    /// The script ran past its time limit and was left running on its own thread (the engine
    /// can't interrupt it): the caller should run no more of this form's scripts.
    pub abandoned: bool,
    /// How many message boxes the script showed: the answers it took from
    /// [`XfaEvent::answers`], so the next script of the event starts after them.
    pub messages: usize,
    /// How long the script waited for the user to answer its message boxes: not counted
    /// against its time limit, nor the event's.
    pub waited: std::time::Duration,
}

/// Most nodes a snapshot may hold.
pub(super) const MAX_NODES: usize = 200_000;

/// Most instances a script may add in one run.
pub(crate) const MAX_ADDED: usize = 1_000;

/// Deepest tree followed.
pub(super) const MAX_DEPTH: usize = 64;

/// Most effects one run may produce (after values set again on the same object are merged).
pub const MAX_EFFECTS: usize = 10_000;

/// Most message boxes one run may show.
pub const MAX_ALERTS: usize = 100;

/// Most console lines one run may print.
pub const MAX_CONSOLE: usize = 1_000;

/// Longest message or console line kept, in characters.
pub(crate) const MAX_LINE: usize = 4_096;

/// Most bytes of text one run may hand back or write: messages, console lines, URLs, names
/// and the values it sets. Past it, more are left out and noted.
pub(crate) const MAX_PAYLOAD: usize = 32 << 20;

/// Longest value a script may put in a field (characters); longer ones are cut and noted.
pub(super) const MAX_VALUE: usize = 65_536;

/// `m` cut to [`MAX_LINE`] characters.
pub(crate) fn clip(m: String) -> String {
    match m.char_indices().nth(MAX_LINE) {
        Some((at, _)) => format!("{}…", m.get(..at).unwrap_or_default()),
        None => m,
    }
}

/// `v` cut to [`MAX_VALUE`] characters, and whether it was cut.
pub(crate) fn clip_value(v: String) -> (String, bool) {
    match v.char_indices().nth(MAX_VALUE) {
        Some((at, _)) => (v.get(..at).unwrap_or_default().to_string(), true),
        None => (v, false),
    }
}

/// The field names of a `resetData` list (comma-separated), each cut to [`MAX_LINE`] and
/// named once, at most as many as a snapshot holds nodes.
pub(crate) fn reset_names(list: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for name in list.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        if out.len() >= MAX_NODES {
            break;
        }
        let name = clip(name.to_string());
        if seen.insert(name.clone()) {
            out.push(name);
        }
    }
    out
}

/// The (property, SOM) an effect setting a property of an object is merged by, see
/// [`XHost::set_at`].
pub(super) fn effect_key(e: &XfaEffect) -> Option<(u8, String)> {
    match e {
        XfaEffect::SetValue { som, .. } => Some((0, som.clone())),
        XfaEffect::SetPresence { som, .. } => Some((1, som.clone())),
        XfaEffect::SetAccess { som, .. } => Some((2, som.clone())),
        // A path never holds `@`, so the attribute after it can't run into the path.
        XfaEffect::SetProperty { som, path, attr, copied, .. } => {
            Some((if *copied { 4 } else { 3 }, format!("{som}\u{0}{path}@{}", attr.as_deref().unwrap_or("#text"))))
        }
        _ => None,
    }
}

/// Bytes of text `e` holds.
pub(super) fn payload(e: &XfaEffect) -> usize {
    match e {
        XfaEffect::SetValue { som, value: s } | XfaEffect::SetPresence { som, presence: s } | XfaEffect::SetAccess { som, access: s } => {
            som.len().saturating_add(s.len())
        }
        XfaEffect::SetProperty { som, path, attr, value, .. } => {
            som.len().saturating_add(path.len()).saturating_add(attr.as_ref().map_or(0, String::len)).saturating_add(value.len())
        }
        XfaEffect::AddInstance { som } | XfaEffect::RemoveInstance { som } => som.len(),
        XfaEffect::OpenAttachment { name, .. } => name.len(),
        XfaEffect::MessageBox(m) => m.bytes(),
        XfaEffect::LaunchUrl(s) | XfaEffect::SetFocus(s) => s.len(),
        XfaEffect::ResetData(names) => names.iter().fold(0usize, |n, s| n.saturating_add(s.len()).saturating_add(std::mem::size_of::<String>())),
        XfaEffect::Print
        | XfaEffect::SaveAs
        | XfaEffect::Beep
        | XfaEffect::Recalculate
        | XfaEffect::Relayout
        | XfaEffect::Highlight(_)
        | XfaEffect::ShowPanel(_) => 0,
    }
}

/// A script's completion value (what a calculate script puts in its field) cut to
/// [`MAX_VALUE`] characters, as values a script sets are, with a note when it was.
pub(crate) fn clip_result(out: &mut XfaOutcome) {
    if let Some(r) = out.result.take() {
        let (r, cut) = clip_value(r);
        if cut {
            out.notes.push(format!("the script's result was longer than {MAX_VALUE} characters; it was cut"));
        }
        out.result = Some(r);
    }
}
