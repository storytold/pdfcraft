use super::model::{
    MAX_ALERTS, MAX_CONSOLE, MAX_DEPTH, MAX_EFFECTS, MAX_NODES, MAX_PAYLOAD, MAX_VALUE, XfaDoc, XfaEffect, XfaKind, XfaNode, clip, clip_value,
    effect_key, payload,
};
use std::sync::Arc;

use super::{Context, HashMap, HashSet, JsResult, Message, RefCell, error};

/// One node of the flattened form, shared by the JavaScript and FormCalc engines. Its text is
/// shared (`Arc<str>`), so the copy each script starts from costs little: the scripts of one
/// event start from the same flattened form until it changes (see [`XHost::new`]).
#[derive(Clone)]
pub(crate) struct HNode {
    pub(crate) name: Arc<str>,
    pub(crate) som: Arc<str>,
    pub(crate) kind: XfaKind,
    pub(crate) value: String,
    pub(crate) numeric: bool,
    pub(crate) presence: Arc<str>,
    pub(crate) access: Arc<str>,
    pub(crate) repeatable: bool,
    pub(crate) occur_min: usize,
    pub(crate) occur_max: Option<usize>,
    pub(crate) index: usize,
    pub(crate) parent: Option<usize>,
    pub(crate) children: Arc<[usize]>,
    /// Removed by `removeInstance`: skipped everywhere.
    pub(crate) gone: bool,
    /// See [`XfaNode::formatted`]; dropped when a script sets the value, which it no longer shows.
    pub(crate) formatted: Option<Arc<str>>,
    /// See [`XfaNode::props`]; instances a script adds share their first instance's.
    pub(crate) props: std::sync::Arc<super::XfaProps>,
    /// A choice list's entries as a script's list methods leave them, one list per `<items>`;
    /// `None` while they are as the template lists them. The hook for PdfCraft's choice-list
    /// methods (`addItem`, `clearItems`; the Series 1 work, not on main yet), which will set it so
    /// that the `items` property reads (see [`super::props::list_entries`]) agree with them.
    /// Nothing sets it yet, so reads follow the template.
    pub(crate) items: Option<Vec<super::props::ItemList>>,
}

thread_local! {
    /// The form the last script on this thread started from, flattened: the next script of the
    /// event starts from a copy of it while the engine sends the same form.
    static BASE: std::cell::RefCell<Option<(Arc<XfaNode>, Vec<HNode>)>> = const { std::cell::RefCell::new(None) };
}

/// Let go of the form the scripts on this thread started from.
#[cfg(target_arch = "wasm32")]
pub(crate) fn forget_base() {
    BASE.with(|b| b.borrow_mut().take());
}

/// `root` flattened under a synthetic `form` node (index 0).
fn flattened(root: &XfaNode) -> Vec<HNode> {
    let mut nodes = vec![HNode {
        name: "form".into(),
        som: "".into(),
        kind: XfaKind::Form,
        value: String::new(),
        numeric: false,
        presence: "visible".into(),
        access: "open".into(),
        repeatable: false,
        occur_min: 0,
        occur_max: None,
        index: 0,
        parent: None,
        children: Arc::from([]),
        gone: false,
        formatted: None,
        props: Arc::default(),
        items: None,
    }];
    if let Some(ci) = flatten(root, Some(0), &mut nodes, 1)
        && let Some(f) = nodes.get_mut(0)
    {
        f.children = Arc::from([ci]);
    }
    nodes
}

/// The form as a script sees and changes it, with the effects it records.
pub(crate) struct XHost {
    pub(crate) nodes: Vec<HNode>,
    pub(crate) effects: Vec<XfaEffect>,
    pub(crate) console: Vec<String>,
    pub(crate) doc: XfaDoc,
    pub(super) added: usize,
    /// Index of `this`.
    pub(crate) current: usize,
    /// The event's activity (`initialize`, `click`, …).
    pub(crate) activity: String,
    /// Where the effect setting a property of an object is in `effects`, by (property, SOM):
    /// setting it again replaces that effect (the last value wins) unless something that
    /// depends on order (rows added or removed, a reset) came after it.
    set_at: HashMap<(u8, String), usize>,
    /// Effects before this index are behind an order-dependent effect.
    barrier: usize,
    alerts: usize,
    dropped_effects: usize,
    clipped_values: usize,
    dropped_alerts: usize,
    dropped_console: usize,
    /// Bytes of text kept in effects, console lines and values written, against [`MAX_PAYLOAD`].
    kept: usize,
    dropped_bytes: usize,
    /// Field properties a script set through `event.target.getField(…)` that the XFA form has
    /// no counterpart for here (`field.readonly`, say), as "SOM: property", at most
    /// [`MAX_UNAPPLIED`] of them.
    unapplied: Vec<String>,
    /// The SOM expressions of the fields and exclusion groups as they were before the first
    /// `removeInstance` (which renumbers the instances after the removed one): a document field
    /// named by one of them that no live node has any more was removed. `None` until then.
    fields_before_removal: Option<HashSet<Arc<str>>>,
    /// What the script wrote to property objects, by (node, property path): read back later in
    /// the run, applied nowhere yet. Charged against [`MAX_PAYLOAD`].
    pub(crate) prop_writes: super::props::PropWrites,
    /// Attributes written to a property past [`super::props::MAX_WRITTEN_ATTRS`], left out.
    pub(super) dropped_prop_writes: usize,
    /// Bytes of edges and corners copied when a script reached sides a border doesn't list,
    /// against [`super::props::MAX_COPIED`].
    pub(super) copied: usize,
    /// The answers to the script's message boxes ([`super::XfaEvent::answers`]).
    pub(crate) answers: Vec<Option<String>>,
    /// Message boxes shown so far ([`super::XfaOutcome::messages`]).
    pub(crate) messages: usize,
}

/// Where the document field a script asks for is in the form (see [`XHost::field_node`]).
pub(crate) enum FieldNode {
    /// The live field or exclusion group at this index, which holds the field's value.
    Live(usize),
    /// A row the script removed held it: the field is no longer in the form.
    Removed,
    /// The form snapshot has no node for it: the document's field is all there is.
    Untracked,
}

/// Most unapplied field properties a run names (see [`XHost::unapplied`]).
const MAX_UNAPPLIED: usize = 20;

impl XHost {
    /// The host for a script on `root` (the template's root subform), with `this` at the node
    /// named by `target`. `xfa.form` is a synthetic root whose child is the root subform.
    /// With `reuse`, the flattened form is kept on this thread for the next script given the
    /// same `root` (the scripts of one event, [`crate::xfa_session`]).
    pub(crate) fn new(root: Arc<XfaNode>, reuse: bool, target: &str, doc: &XfaDoc) -> XHost {
        let nodes = if !reuse {
            flattened(&root)
        } else {
            BASE.with(|b| {
                let mut b = b.borrow_mut();
                match b.as_ref() {
                    Some((r, nodes)) if Arc::ptr_eq(r, &root) => nodes.clone(),
                    _ => {
                        let nodes = flattened(&root);
                        *b = Some((root, nodes.clone()));
                        nodes
                    }
                }
            })
        };
        let current = nodes.iter().position(|n| &*n.som == target && n.kind != XfaKind::Form).unwrap_or(1.min(nodes.len().saturating_sub(1)));
        XHost {
            nodes,
            effects: Vec::new(),
            console: Vec::new(),
            doc: doc.clone(),
            added: 0,
            current,
            set_at: HashMap::new(),
            barrier: 0,
            alerts: 0,
            dropped_effects: 0,
            clipped_values: 0,
            dropped_alerts: 0,
            dropped_console: 0,
            kept: 0,
            dropped_bytes: 0,
            unapplied: Vec::new(),
            activity: String::new(),
            fields_before_removal: None,
            prop_writes: super::props::PropWrites::new(),
            dropped_prop_writes: 0,
            copied: 0,
            answers: Vec::new(),
            messages: 0,
        }
    }

    /// Show message box `m` and return the button picked: the next of the event's answers
    /// (headless runs); past them, the user's answer when the viewer can ask (an app's button
    /// click: the script waits on its thread, as an AcroForm script's `app.alert` does), or
    /// else the buttons' safe default. Past [`crate::interaction::MAX_PROMPTS`] questions nobody
    /// is asked and the safe default is given, as it is when the click's questions are spent
    /// across its script sessions: a form follows the same path either way. `Err`: an answer
    /// `m`'s buttons can't give.
    pub(crate) fn message_box(&mut self, m: Message) -> Result<u8, String> {
        // Clipped before the viewer is asked, as the effect is: the dialog shows no more than is kept.
        let m = Message { text: clip(m.text), title: m.title.map(clip), ..m };
        let at = self.messages;
        self.messages = self.messages.saturating_add(1);
        let invalid = |answer: Option<&str>| {
            let given: String = answer.unwrap_or("null").chars().take(32).collect();
            format!("the answer to the script's message box {} ({given}) is not one of its buttons ({})", at.saturating_add(1), m.buttons.name())
        };
        let reply = match self.answers.get(at) {
            Some(answer) => m.buttons.reply(answer.as_deref()).ok_or_else(|| invalid(answer.as_deref()))?,
            None if crate::interaction::can_ask() => {
                let answer = crate::interaction::ask(crate::interaction::Prompt::Alert(m.clone())).map_err(|e| e.to_string())?;
                m.buttons.reply(answer.as_deref()).ok_or_else(|| invalid(answer.as_deref()))?
            }
            None => m.buttons.safe_default(),
        };
        self.push(XfaEffect::MessageBox(m));
        Ok(reply)
    }

    /// Room for `bytes` more bytes of kept text: charged when there is, a drop counted when not.
    pub(super) fn room(&mut self, bytes: usize) -> bool {
        match self.kept.checked_add(bytes).filter(|k| *k <= MAX_PAYLOAD) {
            Some(k) => {
                self.kept = k;
                true
            }
            None => {
                self.dropped_bytes = self.dropped_bytes.saturating_add(1);
                false
            }
        }
    }

    /// Record an effect: values, presence and access set again on the same object replace the
    /// earlier one; past [`MAX_EFFECTS`] (or [`MAX_ALERTS`] message boxes, or [`MAX_PAYLOAD`]
    /// bytes of text) effects are counted and dropped.
    pub(crate) fn push(&mut self, e: XfaEffect) {
        let e = self.clip_effect(e);
        if self.room(payload(&e)) {
            self.record(e);
        }
    }

    /// Room for `e`, which holds `bytes` of text, charged now: a change to the snapshot is made
    /// only when the effect that applies it will be kept, so a script never sees a change its
    /// effects leave out. An effect that replaces an earlier one needs no new slot. A drop is
    /// counted when there is no room.
    pub(super) fn reserve(&mut self, e: &XfaEffect, bytes: usize) -> bool {
        let replaces = effect_key(e).and_then(|k| self.set_at.get(&k)).is_some_and(|&at| at >= self.barrier && at < self.effects.len());
        if !replaces && self.effects.len() >= MAX_EFFECTS {
            self.dropped_effects += 1;
            return false;
        }
        self.room(bytes)
    }

    /// Set the presence or access of node `i` to what `e` (a [`XfaEffect::SetPresence`] or
    /// [`XfaEffect::SetAccess`]) says, in the snapshot only when the effect is kept.
    pub(crate) fn set_state(&mut self, i: usize, e: XfaEffect) {
        if !self.reserve(&e, payload(&e)) {
            return;
        }
        if let Some(n) = self.nodes.get_mut(i) {
            match &e {
                XfaEffect::SetPresence { presence, .. } => n.presence = presence.as_str().into(),
                XfaEffect::SetAccess { access, .. } => n.access = access.as_str().into(),
                _ => {}
            }
        }
        self.record(e);
    }

    /// `e` with its text cut to the lengths an effect keeps.
    fn clip_effect(&mut self, e: XfaEffect) -> XfaEffect {
        match e {
            XfaEffect::MessageBox(m) => XfaEffect::MessageBox(Message { text: clip(m.text), title: m.title.map(clip), ..m }),
            XfaEffect::LaunchUrl(u) => XfaEffect::LaunchUrl(clip(u)),
            XfaEffect::SetFocus(s) => XfaEffect::SetFocus(clip(s)),
            XfaEffect::ResetData(names) => XfaEffect::ResetData(names.into_iter().map(clip).collect()),
            XfaEffect::ResetFields(names) => XfaEffect::ResetFields(names.into_iter().map(clip).collect()),
            XfaEffect::SetValue { som, value } => {
                let (value, cut) = clip_value(value);
                if cut {
                    self.clipped_values += 1;
                }
                XfaEffect::SetValue { som, value }
            }
            other => other,
        }
    }

    /// Keep `e`, whose bytes are already charged, against the count limits.
    pub(super) fn record(&mut self, e: XfaEffect) {
        if let Some(key) = effect_key(&e) {
            if let Some(&at) = self.set_at.get(&key)
                && at >= self.barrier
                && let Some(slot) = self.effects.get_mut(at)
            {
                *slot = e;
                return;
            }
            if self.effects.len() >= MAX_EFFECTS {
                self.dropped_effects += 1;
                return;
            }
            self.set_at.insert(key, self.effects.len());
            self.effects.push(e);
            return;
        }
        if matches!(e, XfaEffect::MessageBox(_)) {
            if self.alerts >= MAX_ALERTS {
                self.dropped_alerts += 1;
                return;
            }
            self.alerts += 1;
        }
        if self.effects.len() >= MAX_EFFECTS {
            self.dropped_effects += 1;
            return;
        }
        if matches!(e, XfaEffect::AddInstance { .. } | XfaEffect::RemoveInstance { .. } | XfaEffect::ResetData(_) | XfaEffect::ResetFields(_)) {
            self.barrier = self.effects.len() + 1;
        }
        self.effects.push(e);
    }

    pub(crate) fn print(&mut self, line: String) {
        if self.console.len() >= MAX_CONSOLE {
            self.dropped_console += 1;
        } else if self.room(line.len()) {
            self.console.push(line);
        }
    }

    /// A fixed notice from the host itself, kept in the console without a charge to the run's byte
    /// budget, so it cannot displace an effect or text a script's own calls would have kept; only
    /// the console's line limit applies.
    pub(crate) fn notice(&mut self, line: &'static str) {
        if self.console.len() >= MAX_CONSOLE {
            self.dropped_console += 1;
        } else {
            self.console.push(line.into());
        }
    }

    /// What the limits left out.
    pub(crate) fn notes(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.dropped_effects > 0 {
            out.push(format!("the script made more than {MAX_EFFECTS} changes; {} more were left out", self.dropped_effects));
        }
        if self.dropped_alerts > 0 {
            out.push(format!("the script showed more than {MAX_ALERTS} messages; {} more were left out", self.dropped_alerts));
        }
        if self.dropped_console > 0 {
            out.push(format!("the script printed more than {MAX_CONSOLE} console lines; {} more were left out", self.dropped_console));
        }
        if self.dropped_bytes > 0 {
            out.push(format!("the script's changes and output passed {} MiB of text; {} more were left out", MAX_PAYLOAD >> 20, self.dropped_bytes));
        }
        if self.clipped_values > 0 {
            out.push(format!("the script set {} value(s) longer than {MAX_VALUE} characters; they were cut", self.clipped_values));
        }
        if !self.unapplied.is_empty() {
            out.push(format!(
                "the script set field properties through getField that XFA fields don't take this way; they were left as they were: {}",
                self.unapplied.join(", ")
            ));
        }
        if self.dropped_prop_writes > 0 {
            out.push(format!(
                "the script wrote more than {} attributes to one property; {} more were left out",
                super::props::MAX_WRITTEN_ATTRS,
                self.dropped_prop_writes
            ));
        }
        out
    }

    /// Where the document field named `som` (its SOM expression with every index written) is in
    /// the form now.
    pub(crate) fn field_node(&self, som: &str) -> FieldNode {
        let live = self
            .nodes
            .iter()
            .enumerate()
            .position(|(i, n)| &*n.som == som && matches!(n.kind, XfaKind::Field | XfaKind::ExclGroup) && self.is_live(i));
        match live {
            Some(i) => FieldNode::Live(i),
            None if self.fields_before_removal.as_ref().is_some_and(|s| s.contains(som)) => FieldNode::Removed,
            None => FieldNode::Untracked,
        }
    }

    /// Is node `i` still in the form: neither it nor a node above it removed? (The nodes of a
    /// removed row keep their SOM expressions, which the row that moves up takes.)
    pub(crate) fn is_live(&self, i: usize) -> bool {
        let mut at = Some(i);
        for _ in 0..=MAX_DEPTH.saturating_add(1) {
            match at.and_then(|k| self.nodes.get(k)) {
                Some(n) if n.gone => return false,
                Some(n) => at = n.parent,
                None => return true,
            }
        }
        true
    }

    /// Before the first instance is removed: remember the fields' SOM expressions as they are
    /// (see [`XHost::fields_before_removal`]).
    pub(super) fn before_removal(&mut self) {
        if self.fields_before_removal.is_none() {
            let soms = self.nodes.iter().filter(|n| !n.gone && matches!(n.kind, XfaKind::Field | XfaKind::ExclGroup)).map(|n| n.som.clone());
            self.fields_before_removal = Some(soms.collect());
        }
    }

    /// Record `e` as [`XHost::push`] does, and say whether it was kept: a change the script
    /// sees at once is made only when the effect that applies it is.
    pub(crate) fn admit(&mut self, e: XfaEffect) -> bool {
        let e = self.clip_effect(e);
        if !self.reserve(&e, payload(&e)) {
            return false;
        }
        self.record(e);
        true
    }

    /// Note that `what` ("SOM: property") was set through `getField` and not applied.
    pub(crate) fn unapplied(&mut self, what: String) {
        let what = clip(what);
        if self.unapplied.len() < MAX_UNAPPLIED && !self.unapplied.contains(&what) {
            self.unapplied.push(what);
        }
    }

    /// Give node `i` the value `text` when it is a field or exclusion group (nothing else
    /// holds a value; writing one into a subform would put text where another viewer expects
    /// a data group). Returns whether it was.
    pub(crate) fn set_value(&mut self, i: usize, text: String) -> bool {
        let Some(n) = self.nodes.get(i) else { return false };
        if n.gone || !matches!(n.kind, XfaKind::Field | XfaKind::ExclGroup) {
            return false;
        }
        let som = n.som.to_string();
        // Cut here, not only in the effect: later reads in the script see what is saved, and
        // the snapshot stays bounded however often a long value is written.
        let (text, cut) = clip_value(text);
        if cut {
            self.clipped_values += 1;
        }
        // The snapshot's copy and the effect's are charged together, before either is kept:
        // past the byte budget or the effect cap the write is left out of both.
        let effect = XfaEffect::SetValue { som, value: text.clone() };
        if !self.reserve(&effect, text.len().saturating_add(payload(&effect))) {
            return true;
        }
        if let Some(n) = self.nodes.get_mut(i) {
            n.value = text;
            n.formatted = None;
        }
        self.record(effect);
        true
    }
}

pub(super) type Shared = RefCell<XHost>;

/// The form host of the script running in `ctx`.
pub(super) fn host(ctx: &Context) -> JsResult<&Shared> {
    ctx.get_data::<Shared>().ok_or_else(|| error("the XFA script host is not set up"))
}

/// The snapshot `n` and its descendants flattened into `out` under `parent` (to [`MAX_DEPTH`]
/// and [`MAX_NODES`]): the index of `n`'s node, `None` past the limits.
fn flatten(n: &XfaNode, parent: Option<usize>, out: &mut Vec<HNode>, depth: usize) -> Option<usize> {
    if depth > MAX_DEPTH || out.len() >= MAX_NODES {
        return None;
    }
    let idx = out.len();
    out.push(HNode {
        name: n.name.as_str().into(),
        som: n.som.as_str().into(),
        kind: n.kind.unwrap_or(XfaKind::Subform),
        value: n.value.clone(),
        numeric: n.numeric,
        presence: if n.presence.is_empty() { "visible".into() } else { n.presence.as_str().into() },
        access: if n.access.is_empty() { "open".into() } else { n.access.as_str().into() },
        repeatable: n.repeatable,
        occur_min: n.occur_min,
        occur_max: n.occur_max,
        index: n.index,
        parent,
        children: Arc::from([]),
        gone: false,
        formatted: n.formatted.as_deref().map(Arc::from),
        props: Arc::clone(&n.props),
        items: None,
    });
    let mut kids = Vec::new();
    for c in &n.children {
        if let Some(ci) = flatten(c, Some(idx), out, depth + 1) {
            kids.push(ci);
        }
    }
    if let Some(h) = out.get_mut(idx) {
        h.children = kids.into();
    }
    Some(idx)
}
