//! Script prompts suspend the document worker, never the egui event loop. Each prompt is a hosted dialog
//! (`app.dialogs`) whose answer `poll_script_dialog` takes by id and sends back to the waiting worker.
use crate::PdfCraftApp;
use crate::workflows::js_ui::document_name;
use craft::behavior::{DisplayOrder, ItemSource, Selection};
use craft::theme::variant::Tone;
use craft::ui::contract::{ActivateOn, Bind, CollectionEvent, Props as _, SelectMode, Show as _, ShowCollection as _};
use craft::ui::dialog::{DialogId, DialogResult, DialogStack, Prompt, PromptChoice, StackDialog, StandardPrompt, dialog_id};
use craft::ui::display::{Elide, Text};
use craft::ui::list::{List, ListRow, OpenSet};
use craft::ui::runtime::frame;
use craft::ui::sections::{DialogRole, FooterButton};
use craft::ui::text::TextField;
use pdfcraft_engine::{
    DocId,
    js::{InteractiveEvent, JsOutput, MenuItem, Message, MessageButtons, Outcome, PendingScript, Prompt as ScriptPrompt},
};
use std::borrow::Cow;
use std::sync::mpsc::{Sender, TryRecvError};
use std::time::{Duration, Instant};

/// The most bytes a text answer may hold; a longer one is not accepted.
const MAX_ANSWER_BYTES: usize = 4096;

/// What the open prompt is, so its answer is taken as the right type and a cancellation gives the right reply.
#[derive(Clone, Copy, Debug)]
enum Asked {
    /// A message box (`StandardPrompt`): Proceed answers `proceed`, Alternate answers "3", and Cancel or Escape
    /// answers `on_cancel`, the button set's safe default.
    Alert { proceed: &'static str, on_cancel: &'static str },
    /// A text question or a menu (`ScriptPromptDialog`); a cancellation answers nothing.
    Dialog,
}

pub(crate) struct Pending {
    run: PendingScript,
    reply: Option<Sender<Option<String>>>,
    dialog: Option<DialogId>,
    asked: Option<Asked>,
    started: Instant,
    zoom: f64,
    page: usize,
    /// The view the script was started in ([`crate::DocView::view_key`]): `zoom` and `page` are its own. Once that view
    /// is closed, the one that stands in for it.
    view: u64,
    /// The actions a link chains after this script, held until it has ended.
    chain: Option<crate::canvas::HeldChain>,
}

/// The line naming the document a prompt comes from.
fn document_line(document: &str) -> String {
    crate::i18n::fmt(tl!("Document: {name}"), &[("name", document)]).to_string()
}

/// The caption every script prompt carries, so the document's own title cannot pass for the app's.
fn caption() -> String {
    tl!("This document's script is asking").to_string()
}

/// A script message box with the button set the script asked for.
fn alert_prompt(run: DocId, document: &str, message: &Message) -> (StandardPrompt, Asked) {
    let yes_no = matches!(message.buttons, MessageButtons::YesNo | MessageButtons::YesNoCancel);
    let on_cancel = match message.buttons {
        MessageButtons::Ok => "1",
        MessageButtons::YesNo => "3",
        _ => "2",
    };
    let mut prompt = StandardPrompt::custom(message.text.clone()).title(caption()).paragraph(document_line(document));
    if let Some(title) = message.title.as_ref().filter(|t| !t.is_empty()) {
        prompt = prompt.paragraph(title.clone());
    }
    prompt = prompt.button(PromptChoice::Proceed, if yes_no { tl!("Yes").to_string() } else { tl!("OK").to_string() });
    if yes_no {
        // Production's order: No between Cancel and Yes.
        prompt = prompt.button(PromptChoice::Alternate, tl!("No").to_string()).alternate_role(craft::ui::sections::DialogRole::Alternative);
    }
    // One script runs at a time and its prompt closes before the next opens, so the run names the instance.
    let prompt = prompt.button(PromptChoice::Cancel, tl!("Cancel").to_string()).instance(("script.prompt", run.0));
    (prompt, Asked::Alert { proceed: if yes_no { "4" } else { "1" }, on_cancel })
}

/// One row of a menu prompt's tree, in the order a depth-first walk reaches it.
struct Node {
    name: String,
    value: String,
    enabled: bool,
    depth: usize,
    group: bool,
}

/// The menu `items` as rows in depth-first order, keyed by their place in `out`. The engine bounds a menu's depth.
fn flatten(items: &[MenuItem], depth: usize, out: &mut Vec<Node>) {
    for item in items {
        out.push(Node { name: item.name.clone(), value: item.value.clone(), enabled: item.enabled, depth, group: !item.children.is_empty() });
        flatten(&item.children, depth + 1, out);
    }
}

/// The rows of `nodes` that show: those whose groups above them are all open.
fn shown_nodes(nodes: &[Node], open: &OpenSet<usize>) -> Vec<usize> {
    let mut shown = Vec::new();
    let mut closed_at: Option<usize> = None;
    for (at, node) in nodes.iter().enumerate() {
        if closed_at.is_some_and(|depth| node.depth > depth) {
            continue;
        }
        closed_at = (node.group && !open.is_open(&at)).then_some(node.depth);
        shown.push(at);
    }
    shown
}

/// The shown rows of a menu as the display order of a tree list.
struct MenuTree<'a> {
    nodes: &'a [Node],
    shown: &'a [usize],
    open: &'a OpenSet<usize>,
}

impl MenuTree<'_> {
    fn node(&self, at: usize) -> Option<&Node> {
        self.shown.get(at).and_then(|key| self.nodes.get(*key))
    }
}

impl DisplayOrder<usize> for MenuTree<'_> {
    fn len(&self) -> usize {
        self.shown.len()
    }

    fn key(&self, at: usize) -> usize {
        self.shown.get(at).copied().unwrap_or_default()
    }

    fn index_of(&self, key: &usize) -> Option<usize> {
        self.shown.iter().position(|node| node == key)
    }

    fn depth(&self, at: usize) -> usize {
        self.node(at).map_or(0, |node| node.depth)
    }

    fn has_children(&self, at: usize) -> bool {
        self.node(at).is_some_and(|node| node.group)
    }

    fn open(&self, at: usize) -> bool {
        self.shown.get(at).is_some_and(|key| self.open.is_open(key))
    }

    fn text(&self, at: usize) -> Option<Cow<'_, str>> {
        self.node(at).map(|node| Cow::Borrowed(node.name.as_str()))
    }
}

impl ItemSource<usize> for MenuTree<'_> {}

/// What a `ScriptPromptDialog` asks.
enum Body {
    /// A text question; `text` is the answer being typed.
    Text { title: String, question: String, label: String, password: bool, text: String },
    /// A menu: only an enabled leaf answers.
    Menu { nodes: Vec<Node>, open: OpenSet<usize>, selection: Selection<usize> },
}

/// A script's text question or menu, over the app's own caption and the document's name. Its answer is the typed
/// text or the chosen leaf's value; cancelling gives none.
pub(crate) struct ScriptPromptDialog {
    id: DialogId,
    document: String,
    body: Body,
}

impl ScriptPromptDialog {
    /// The dialog for `prompt` of document `run`, or `None` for a message box, which the standard prompt answers.
    fn for_prompt(run: DocId, document: String, prompt: ScriptPrompt) -> Option<Self> {
        let body = match prompt {
            ScriptPrompt::Text { title, question, password, label, default, .. } => Body::Text { title, question, label, password, text: default },
            ScriptPrompt::Menu(items) => {
                let mut nodes = Vec::new();
                flatten(&items, 0, &mut nodes);
                Body::Menu { nodes, open: OpenSet::new(), selection: Selection::default() }
            }
            ScriptPrompt::Alert(_) => return None,
        };
        Some(ScriptPromptDialog { id: dialog_id(("script.prompt", run.0)), document, body })
    }
}

impl StackDialog for ScriptPromptDialog {
    type Result = Option<String>;

    fn id(&self) -> DialogId {
        self.id
    }

    fn show(&mut self, ui: &mut egui::Ui, _: &DialogStack) -> Option<DialogResult<Option<String>>> {
        let Self { document, body, .. } = self;
        let mut prompt = match &*body {
            Body::Text { question, .. } => Prompt::new(caption(), question.clone()),
            Body::Menu { .. } => Prompt::new(caption(), String::new()),
        };
        let accepts = matches!(body, Body::Text { .. });
        if let Body::Text { title, label, password, .. } = &*body {
            if *password {
                prompt = prompt.tone(
                    Tone::Warn,
                    tl!("This request comes from the document, not PdfCraft. Only enter a password if you trust this document.").to_string(),
                );
            }
            if !title.is_empty() {
                prompt = prompt.paragraph(title.clone());
            }
            if !label.is_empty() {
                prompt = prompt.paragraph(label.clone());
            }
        }
        let mut answers = Vec::new();
        if accepts {
            answers.push(FooterButton::new(tl!("OK").to_string(), DialogRole::Accept));
        }
        answers.push(FooterButton::new(tl!("Cancel").to_string(), DialogRole::Cancel));
        let line = document_line(document);
        let mut chosen: Option<String> = None;
        // PLAN: the text field takes no initial-focus prop; the user clicks it or tabs to it.
        let out = prompt
            .answers(answers)
            .extras(|ui| {
                Text::new(line.clone()).elide(Elide::End).show(ui);
                match &mut *body {
                    Body::Text { text, password, .. } => {
                        let field = TextField::new(tl!("Answer").to_string(), Bind::bound(&mut *text)).limit(MAX_ANSWER_BYTES);
                        if *password {
                            field.masked().show(ui);
                        } else {
                            field.show(ui);
                        }
                    }
                    Body::Menu { nodes, open, selection } => {
                        let shown = shown_nodes(nodes, open);
                        let groups: Vec<usize> = nodes.iter().enumerate().filter(|(_, node)| node.group).map(|(at, _)| at).collect();
                        let tree = MenuTree { nodes, shown: &shown, open };
                        let listed = List::<usize>::new(tl!("Choices").to_string())
                            .tree(true)
                            .natural_height(true)
                            .select(SelectMode::Single)
                            .activate(ActivateOn::Click)
                            .selection(Bind::bound(&mut *selection))
                            .show_items(ui, &tree, &mut |key, _| match tree.nodes.get(*key) {
                                Some(node) if node.name == "-" => ListRow::spacer(),
                                Some(node) => {
                                    let row = ListRow::new(node.name.clone()).depth(node.depth).enabled(node.enabled);
                                    if node.group { row.group(tree.open.is_open(key)) } else { row }
                                }
                                None => ListRow::new(String::new()),
                            });
                        for event in &listed.events {
                            match event {
                                CollectionEvent::Activate(key) => {
                                    if let Some(node) = nodes.get(*key) {
                                        if node.group {
                                            let now = open.is_open(key);
                                            open.set(key, !now);
                                        } else if node.enabled && node.name != "-" {
                                            chosen = Some(node.value.clone());
                                        }
                                    }
                                }
                                CollectionEvent::Open(change) => open.apply(&change.key, change.open, change.all, &groups),
                                _ => {}
                            }
                        }
                    }
                }
            })
            .show(ui);
        if let Some(value) = chosen {
            return Some(DialogResult::Ok(Some(value)));
        }
        match out.picked {
            Some(0) if accepts => match &*body {
                Body::Text { text, .. } if text.len() <= MAX_ANSWER_BYTES => Some(DialogResult::Ok(Some(text.clone()))),
                _ => None,
            },
            Some(_) => Some(DialogResult::Cancel),
            None => None,
        }
    }
}

/// Consume the current prompt before replying so two UI events cannot resume it twice.
fn reply_to_prompt(ctx: &egui::Context, pending: &mut Pending, answer: Option<String>, cancel: bool) {
    if let Some(reply) = pending.reply.take() {
        let answer = if cancel {
            match pending.asked {
                Some(Asked::Alert { on_cancel, .. }) => Some(on_cancel.to_owned()),
                _ => None,
            }
        } else {
            answer
        };
        let _ = reply.send(answer);
    }
    pending.dialog = None;
    pending.asked = None;
    pending.started = Instant::now();
    frame::request_repaint_after(ctx, 0.0);
}

impl PdfCraftApp {
    /// Start one explicit button interaction with captured document/view state and leave egui responsive. `origin` is the
    /// key of the view the button was clicked in, else the tab in use.
    pub(crate) fn start_ui_script(&mut self, id: DocId, script: &str, field: Option<&str>, identity: Option<u64>, origin: Option<u64>) {
        self.start_script_with(id, origin, |s| s.start_javascript_target(id, script, field, identity));
    }
    /// Start link `index` on page `page`'s JavaScript action (0-based) as a button's runs: its
    /// menus and questions are asked without blocking the window (#2081). `origin` is the key of the
    /// view the link was followed in, else the tab in use.
    pub(crate) fn start_link_script(&mut self, id: DocId, page: usize, index: usize, origin: Option<u64>) {
        self.start_script_with(id, origin, |s| s.start_link_javascript(id, page, index));
    }
    /// The page and zoom of document `id`'s view as the running script's own click left them: a
    /// link's click is not the reader moving away while the script runs, which would discard what
    /// it did.
    pub(crate) fn script_follows_view(&mut self, id: DocId) {
        let Some(pending) = self.script_pending.as_mut().filter(|p| p.run.id == id) else { return };
        if let Some(view) = self.views.iter().find(|v| v.view_key() == pending.view) {
            pending.zoom = view.zoom();
            pending.page = view.current();
        }
    }
    /// Holds the actions a link chains after the script just started: they run when it has
    /// completed, failed or been cancelled (`poll_script_dialog`).
    pub(crate) fn hold_link_chain(&mut self, chain: crate::canvas::HeldChain) {
        if let Some(pending) = self.script_pending.as_mut() {
            pending.chain = Some(chain);
        }
    }
    /// Runs the chain a link's script held, now that the script has ended.
    fn release_link_chain(&mut self, ctx: &egui::Context, chain: Option<crate::canvas::HeldChain>) {
        if let Some(chain) = chain {
            crate::canvas::run_held_chain(self, ctx, chain);
        }
    }
    fn start_script_with(
        &mut self,
        id: DocId,
        origin: Option<u64>,
        start: impl FnOnce(&mut pdfcraft_engine::Session) -> Result<PendingScript, pdfcraft_engine::EditError>,
    ) {
        if self.script_pending.is_some() {
            self.notify("Another form script is active; this click was not run");
            return;
        }
        let Some(view) = self.script_tab(id, origin).and_then(|i| self.views.get(i)) else { return };
        let (zoom, page, highlight, view) = (view.zoom(), view.current(), view.session.highlight_fields, view.view_key());
        self.session.set_javascript_view(id, zoom * 100.0, highlight, page);
        match start(&mut self.session) {
            Ok(run) => {
                self.script_pending =
                    Some(Pending { run, reply: None, dialog: None, asked: None, started: Instant::now(), zoom, page, view, chain: None });
            }
            Err(e) => self.notify(e.to_string()),
        }
    }

    /// Takes the answer of the hosted prompt `id` that `asked` describes, as the reply the worker waits for: the
    /// answer, or a cancellation.
    fn take_prompt_result(&mut self, id: DialogId, asked: Asked) -> Option<DialogResult<Option<String>>> {
        match asked {
            Asked::Alert { proceed, .. } => {
                self.dialogs.take_by_id::<StandardPrompt>(id).map(|result| match result.ok().map(|answer| answer.choice) {
                    Some(PromptChoice::Proceed) => DialogResult::Ok(Some(proceed.to_owned())),
                    Some(PromptChoice::Alternate) => DialogResult::Ok(Some("3".to_owned())),
                    _ => DialogResult::Cancel,
                })
            }
            Asked::Dialog => self.dialogs.take_by_id::<ScriptPromptDialog>(id),
        }
    }

    /// Closes the prompt `pending` has open, before its run is dropped; the cancellation it leaves is taken so it
    /// does not linger in the host.
    fn close_script_prompt(&mut self, ctx: &egui::Context, pending: &Pending) {
        if let (Some(id), Some(asked)) = (pending.dialog, pending.asked) {
            self.dialogs.cancel_by_id(ctx, id);
            let _ = self.take_prompt_result(id, asked);
        }
    }

    /// Opens the hosted dialog for `prompt` above any open dialog and returns its id and what it answers with.
    fn open_script_prompt(&mut self, run: DocId, prompt: ScriptPrompt) -> Option<(DialogId, Asked)> {
        let document = self.session.get(run).map(|d| document_name(&d.name)).unwrap_or_default();
        if let ScriptPrompt::Alert(message) = &prompt {
            let (alert, asked) = alert_prompt(run, &document, message);
            // PLAN: assumed `dialogs::host::open_over(app: &mut PdfCraftApp, dialog: D) -> DialogId` (pdf-hub-w2)
            return Some((crate::dialogs::host::open_over(self, alert), asked));
        }
        let dialog = ScriptPromptDialog::for_prompt(run, document, prompt)?;
        Some((crate::dialogs::host::open_over(self, dialog), Asked::Dialog))
    }

    /// Receive worker prompts/results and invalidate stale or timed-out interactions before applying their edits.
    pub(crate) fn poll_script_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut pending) = self.script_pending.take() else { return };
        // An XFA click reads no view state, so scrolling or zooming while it runs leaves it be.
        let xfa = pending.run.is_xfa();
        let (id, zoom, page) = (pending.run.id, pending.zoom, pending.page);
        let unmoved = |v: &crate::DocView| xfa || (v.zoom() == zoom && v.current() == page);
        // When the tab it was started in is gone, another one at the same place stands in for it from now on, the tab in
        // use first: the check below and the script's requests go by that one tab.
        if self.tab_with_key(pending.view).is_none() {
            let fits = |i: &usize| self.views.get(*i).is_some_and(|v| v.id == id && unmoved(v));
            let stand_in = self.asking_tab(id).filter(fits).or_else(|| (0..self.views.len()).find(fits));
            if let Some(view) = stand_in.and_then(|i| self.views.get(i)) {
                pending.view = view.view_key();
            }
        }
        let current = (self.active_ids().is_some_and(|(_, id)| id == pending.run.id)
            || self.compare.as_ref().is_some_and(|c| {
                c.side_by_side
                    && (c.old == pending.run.id || c.new == pending.run.id)
                    && self.active_ids().is_some_and(|(_, active)| active == c.old || active == c.new)
            }))
            && self.session.script_pending_current(&pending.run)
            && self.tab_with_key(pending.view).and_then(|i| self.views.get(i)).is_some_and(unmoved);
        if !current {
            self.close_script_prompt(ctx, &pending);
            self.session.discard_javascript(&pending.run);
            // The user clicked an XFA button and saw nothing happen: say why.
            if xfa {
                self.notify("The document changed while the form's script ran; what it did was not kept");
            }
            self.release_link_chain(ctx, pending.chain.take());
            return;
        }
        // An XFA click is bounded by its own limits (the engine's start, the click's and the
        // calculations' budgets, laying the form out again), which can add up past 10 s: this
        // is only a backstop.
        let limit = Duration::from_secs(if xfa { 60 } else { 10 });
        if (pending.dialog.is_none() && pending.started.elapsed() > limit)
            || (pending.dialog.is_some() && pending.started.elapsed() > Duration::from_secs(300))
        {
            self.close_script_prompt(ctx, &pending);
            self.session.timeout_javascript(pending.run);
            self.notify("The form script timed out; its result was discarded");
            self.release_link_chain(ctx, pending.chain.take());
            return;
        }
        if let (Some(id), Some(asked)) = (pending.dialog, pending.asked)
            && let Some(result) = self.take_prompt_result(id, asked)
        {
            let (answer, cancel) = match result {
                DialogResult::Ok(Some(answer)) => (Some(answer), false),
                _ => (None, true),
            };
            reply_to_prompt(ctx, &mut pending, answer, cancel);
        }
        if pending.dialog.is_none() {
            match pending.run.receiver.try_recv() {
                Ok(InteractiveEvent::Prompt(prompt, reply)) => match self.open_script_prompt(pending.run.id, prompt) {
                    Some((dialog, asked)) => {
                        pending.reply = Some(reply);
                        pending.dialog = Some(dialog);
                        pending.asked = Some(asked);
                        pending.started = Instant::now();
                    }
                    // Dropping `reply` cancels the question for the worker.
                    None => drop(reply),
                },
                Ok(InteractiveEvent::Complete(out)) => {
                    let (id, origin) = (pending.run.id, pending.view);
                    match self.session.finish_javascript(pending.run, out) {
                        Ok(out) => {
                            self.refresh_tab_in_use(ctx, id);
                            self.redraw_for_layers(id, &out.layers);
                            let mut out = click_output(out);
                            // What the click's changes set off (calculations, validations) is part of the same
                            // click, after it: one failure notice for both.
                            self.append_set_off_output(id, &mut out);
                            self.handle_js_from(ctx, id, out, origin);
                        }
                        Err(e) => self.notify(e.to_string()),
                    }
                    self.release_link_chain(ctx, pending.chain.take());
                    return;
                }
                Err(TryRecvError::Disconnected) => {
                    self.session.discard_javascript(&pending.run);
                    self.notify("The form script stopped unexpectedly");
                    self.release_link_chain(ctx, pending.chain.take());
                    return;
                }
                Err(TryRecvError::Empty) => {}
            }
        }
        // Input events wake egui immediately; idle prompts only need a coarse timeout check.
        frame::request_repaint_after(ctx, if pending.dialog.is_some() { 1.0 } else { 0.016 });
        self.script_pending = Some(pending);
    }
}

/// The output of a finished click script. Document-script errors stay in `errors` (the console shows them) and are
/// also named in `doc_errors`, so the failure notice leaves them to the document-script notice.
fn click_output(out: Outcome) -> JsOutput {
    JsOutput {
        alerts: Vec::new(),
        console: out.console,
        requests: out.requests,
        errors: out.error.into_iter().chain(out.doc_errors.iter().cloned()).collect(),
        doc_errors: out.doc_errors,
    }
}

#[cfg(test)]
mod click_output_tests {
    use super::*;

    /// A click whose document script throws gets the document-script notice, not the click's failure notice, and the
    /// console still shows the error.
    #[test]
    fn a_clicks_document_script_error_gets_the_document_script_notice() {
        let ctx = egui::Context::default();
        let mut app = PdfCraftApp::for_unit_tests();
        let bytes = app.session.create_blank(200.0, 300.0, 1).unwrap();
        app.open_bytes(&ctx, "synthetic.pdf", None, bytes.to_vec()).unwrap();
        let id = app.active_ids().unwrap().1;
        let detail = "document script 1: TypeError: boom";
        app.handle_js(&ctx, id, click_output(Outcome { doc_errors: vec![detail.into()], ..Default::default() }));
        assert!(app.script_failure.is_none(), "a document script's error gets no failure notice");
        assert!(app.script_messages.iter().any(|m| m.text.contains(detail)), "{:?}", app.script_messages);
        assert!(app.js_console.log.iter().any(|l| l.contains(detail)), "{:?}", app.js_console.log);
    }
}

#[cfg(test)]
mod review_tests {
    use super::*;
    /// The central shortcut/page-input gate must see a real hosted script prompt.
    #[test]
    fn a_script_prompt_blocks_document_input_until_answered() {
        let ctx = &egui::Context::default();
        let mut app = PdfCraftApp::for_unit_tests();
        let bytes = app.session.create_blank(200.0, 300.0, 1).unwrap();
        app.open_bytes(ctx, "synthetic.pdf", None, bytes.to_vec()).unwrap();
        let id = app.active_ids().unwrap().1;
        app.start_ui_script(id, "app.response({cQuestion:'Wait'});", None, None, None);
        let ctx = egui::Context::default();
        for _ in 0..300 {
            app.poll_script_dialog(&ctx);
            if app.script_pending.as_ref().is_some_and(|p| p.dialog.is_some()) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let dialog = app.script_pending.as_ref().unwrap().dialog.expect("the prompt opened");
        assert!(app.modal_open(), "an unanswered script prompt must block document input");
        assert!(app.dialogs.stack().contains(dialog), "the prompt is a hosted dialog");
        assert!(app.dialogs.cancel_by_id(&ctx, dialog));
        for _ in 0..300 {
            app.poll_script_dialog(&ctx);
            if app.script_pending.is_none() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(app.script_pending.is_none());
        assert!(!app.modal_open());
    }
}

#[cfg(test)]
mod review13_ui_tests {
    use super::*;
    use craft::host::{AppInfo, Host, Picked, ScriptedFiles, Wake};
    use craft::platform::clipboard::{Clipboard, EventClipboard};
    use craft::platform::open::FileIntake;
    use craft::platform::watch::FileWatch;
    use craft::ui::notices::PostedNotice;
    use std::path::PathBuf;
    use std::sync::Arc;

    const CREATED_AT: i64 = 1_700_000_000;

    /// Create a native app over `files` with a visible synthetic blank document and no renderer.
    fn app_over(ctx: &egui::Context, files: Arc<ScriptedFiles>) -> (PdfCraftApp, DocId) {
        let host = Host::builder(AppInfo { id: "pdfcraft", name: "PdfCraft", version: "0" }).files(files).build();
        let (intake, _) = FileIntake::new(Wake::none());
        let clipboard = Clipboard::new(EventClipboard::new(|| 0, |_| Ok(0)));
        let services = crate::AppServices::new(Wake::none(), clipboard, None, None, intake, FileWatch::new(Wake::none()).inline());
        let mut app = PdfCraftApp::with_host(Arc::new(host), services);
        app.session = std::mem::take(&mut app.session).with_clock(|| CREATED_AT);
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        let bytes = app.session.create_blank(200.0, 300.0, 2).unwrap();
        app.open_bytes(ctx, "synthetic.pdf", None, bytes.to_vec()).unwrap();
        let id = app.active_ids().unwrap().1;
        (app, id)
    }
    fn app(ctx: &egui::Context) -> (PdfCraftApp, DocId) {
        app_over(ctx, Arc::new(ScriptedFiles::new()))
    }
    /// Refused clicks and execution/prompt timeouts are visible, while stale runs stay silent.
    #[test]
    fn busy_and_timeout_notices_do_not_claim_worker_termination() {
        let ctx = egui::Context::default();
        for (timeout, prompt) in [(true, false), (true, true), (false, false)] {
            let (mut app, id) = app(&ctx);
            app.start_ui_script(id, "app.response({cQuestion:'Wait'});", None, None, None);
            app.start_ui_script(id, "var shouldNotRun=1;", None, None, None);
            assert!(app.posted_notices.contains(&PostedNotice::new("Another form script is active; this click was not run")));
            app.posted_notices.clear();
            if prompt {
                let deadline = Instant::now() + Duration::from_secs(5);
                while app.script_pending.as_ref().unwrap().dialog.is_none() && Instant::now() < deadline {
                    app.poll_script_dialog(&ctx);
                    std::thread::sleep(Duration::from_millis(5));
                }
                assert!(app.script_pending.as_ref().unwrap().dialog.is_some());
            }
            if timeout {
                app.script_pending.as_mut().unwrap().started = Instant::now() - Duration::from_secs(if prompt { 301 } else { 11 });
            } else {
                app.views.iter_mut().find(|v| v.id == id).unwrap().view.zoom += 1.0;
            }
            app.poll_script_dialog(&ctx);
            assert!(app.script_pending.is_none());
            if timeout {
                assert_eq!(app.posted_notices, [PostedNotice::new("The form script timed out; its result was discarded")]);
            } else {
                assert!(app.posted_notices.is_empty());
            }
        }
    }
    /// Script completion keeps globals in the source realm. Its Save As and Print requests target the source document.
    #[test]
    fn non_active_comparison_document_completes_native_script() {
        let ctx = &egui::Context::default();
        for request in ["", "app.execMenuItem('SaveAs');", "print();"] {
            let saved = PathBuf::from("/scripted/source.pdf");
            let files = Arc::new(ScriptedFiles::answering([Picked::Saved { path: saved.clone(), file_type: None }]));
            let (mut app, old) = app_over(ctx, files.clone());
            app.views.iter_mut().find(|v| v.id == old).unwrap().view.current = 1;
            let bytes = app.session.create_blank(200.0, 300.0, 1).unwrap();
            app.open_bytes(ctx, "new.pdf", None, bytes.to_vec()).unwrap();
            let new = app.active_ids().unwrap().1;
            assert_ne!(new, old);
            let new_before = app.session.save_bytes(new).unwrap();
            app.compare_old = Some(old);
            app.run_compare(&egui::Context::default());
            assert!(app.compare.as_ref().unwrap().side_by_side);
            app.printer_source = Some(std::sync::Arc::new(Vec::new));
            let source_before = app.session.get(old).unwrap().saved_bytes();
            // Make Save As write a different /ModDate even when the test finishes within one second.
            app.session = std::mem::take(&mut app.session).with_clock(|| CREATED_AT + 1);
            app.start_ui_script(old, &format!("var comparisonKept=42;{request}"), None, None, None);
            let ctx = egui::Context::default();
            // Wait for the real worker, then deliver its event to a single UI pass. The test
            // covers completion routing; worker scheduling must not trigger the UI's timeout.
            let pending = app.script_pending.as_mut().expect("script started");
            let event = pending.run.receiver.recv_timeout(Duration::from_secs(60)).expect("script worker completed");
            assert!(matches!(event, InteractiveEvent::Complete(_)), "this script has no prompts");
            let (send, receive) = std::sync::mpsc::channel();
            send.send(event).expect("completion queued");
            pending.run.receiver = receive;
            pending.started = Instant::now();
            app.poll_script_dialog(&ctx);
            assert!(app.script_pending.is_none());
            assert_eq!(
                app.session.run_javascript(old, "comparisonKept", None).unwrap().result.as_deref(),
                Some("42"),
                "script completion for {request:?} keeps the source's global"
            );
            // The Save As answer triggers a full rewrite, which may reset the document's script realm.
            app.save_flow_pass(&ctx);
            assert_eq!(app.session.save_bytes(new).unwrap(), new_before);
            assert!(app.session.get(new).unwrap().path.is_none());
            if request.contains("SaveAs") {
                assert_eq!(app.active_ids().unwrap().1, new, "Save As need not change the comparison tab");
                assert_eq!(app.session.get(old).unwrap().path.as_deref(), saved.to_str());
                let written = files.file(&saved).unwrap();
                assert!(!written.starts_with(source_before.as_slice()), "Save As replaces the original byte prefix");
                let mut reopened = pdfcraft_engine::Session::new();
                let id = reopened.open("saved.pdf", None, std::sync::Arc::new(written), None).unwrap();
                assert_eq!(reopened.get(id).unwrap().info.pages.len(), 2, "the saved file is the two-page source, not the one-page active file");
            } else if request == "print();" {
                assert_eq!(app.active_ids().unwrap().1, old, "Print must retain its source as the active document");
                assert!(app.dialogs.is_open::<craft::print::ui::HostedPrint>());
                assert_eq!(app.print_draft.current_page, 1);
                assert!(files.file(&saved).is_none());
            } else {
                assert_eq!(app.active_ids().unwrap().1, new);
                assert!(files.file(&saved).is_none());
            }
        }
    }
    /// Script focus reveals the requested field page before opening its editor.
    #[test]
    fn script_focus_reveals_an_offscreen_widget() {
        let _ctx = &egui::Context::default();
        let ctx = &egui::Context::default();
        let (mut app, id) = app(ctx);
        app.session
            .apply(
                id,
                pdfcraft_engine::Edit::AddField {
                    page: 1,
                    rect: [20.0, 20.0, 120.0, 40.0],
                    kind: pdfcraft_engine::NewField::Text { multiline: false },
                    name: Some("later".into()),
                },
            )
            .unwrap();
        app.handle_js(ctx, id, JsOutput { requests: vec![pdfcraft_engine::js::Request::Focus("later".into())], ..Default::default() });
        let view = app.views.iter().find(|v| v.id == id).unwrap();
        assert_eq!(view.current(), 1);
        assert_eq!(view.session.forms.focus.as_ref().unwrap().name, "later");
    }
}

#[cfg(test)]
mod link_script_tests {
    use super::*;

    /// A one-page PDF whose only annotation is a link running `script`, and a field `log`.
    fn linked(script: &str) -> Vec<u8> {
        let objs = [
            "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R] /DA (/Helv 0 Tf 0 g) /DR << /Font << /Helv 5 0 R >> >> >> >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>".into(),
            "<< /Type /Page /Parent 2 0 R /Annots [6 0 R 4 0 R] >>".into(),
            "<< /Type /Annot /Subtype /Widget /FT /Tx /T (log) /V () /Rect [20 250 180 270] /P 3 0 R /F 4 >>".into(),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".into(),
            format!("<< /Type /Annot /Subtype /Link /Rect [20 20 180 60] /Border [0 0 0] /A << /S /JavaScript /JS ({script}) >> >>"),
        ];
        pdf_of(&objs)
    }

    /// A PDF of the objects `objs`, numbered from 1; the first is its catalog.
    fn pdf_of(objs: &[String]) -> Vec<u8> {
        let mut pdf = b"%PDF-1.7\n".to_vec();
        let mut offsets = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            offsets.push(pdf.len());
            pdf.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
        }
        let xref = pdf.len();
        pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
        for o in offsets {
            pdf.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
        }
        pdf.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
        pdf
    }

    /// Clicking a JavaScript link runs its action without blocking: its popup menu is the
    /// window's prompt, the answer resumes it, and its field change and openDoc consent apply.
    #[test]
    fn a_javascript_link_asks_its_menu_and_applies_its_result() {
        let _ctx = &egui::Context::default();
        let ctx = &egui::Context::default();
        // An absolute path on this system (the document has no folder): on Windows, Acrobat's
        // `/C/…` form, which reads as `C:/…`.
        let path = if cfg!(windows) { "/C/abs/other.pdf" } else { "/abs/other.pdf" };
        let script = format!("getField\\('log'\\).value = app.popUpMenuEx\\({{cName:'A', cReturn:'a'}}\\) + event.type; app.openDoc\\('{path}'\\);");
        let mut app = PdfCraftApp::for_unit_tests();
        app.open_bytes(ctx, "link.pdf", None, linked(&script)).unwrap();
        let id = app.active_ids().unwrap().1;
        app.run_link_script(ctx, id, 0, 0, None);
        // The worker's question is read from its reply channel, before any pass hosts it.
        let deadline = Instant::now() + Duration::from_secs(5);
        let (prompt, reply) = loop {
            match app.script_pending.as_ref().unwrap().run.receiver.try_recv() {
                Ok(InteractiveEvent::Prompt(prompt, reply)) => break (prompt, reply),
                Ok(InteractiveEvent::Complete(_)) | Err(TryRecvError::Disconnected) => panic!("the script ended without asking"),
                Err(TryRecvError::Empty) => {
                    assert!(Instant::now() < deadline, "the script did not ask");
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        };
        assert!(matches!(&prompt, ScriptPrompt::Menu(items) if items.len() == 1 && items[0].value == "a"), "{prompt:?}");
        reply.send(Some("a".into())).unwrap();
        let ctx = egui::Context::default();
        for _ in 0..400 {
            app.poll_script_dialog(&ctx);
            if app.script_pending.is_none() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(app.script_pending.is_none());
        let log = app.session.get(id).unwrap().form.iter().find(|f| f.name == "log").unwrap().value.clone();
        assert_eq!(log, ["aLink"]);
        assert!(app.pending_remote_link.as_ref().is_some_and(|p| p.path.ends_with("other.pdf")), "openDoc waits for consent");
    }

    /// In split view a script started in the second pane reads that pane's page, and what it changes shows there too.
    #[test]
    fn a_script_in_the_second_pane_works_on_that_pane() {
        let ctx = &egui::Context::default();
        let mut app = PdfCraftApp::for_unit_tests();
        app.open_bytes(ctx, "link.pdf", None, linked("")).unwrap();
        let id = app.active_ids().unwrap().1;
        app.session.apply(id, pdfcraft_engine::Edit::InsertBlankPage { at: 1, width: 200.0, height: 300.0 }).unwrap();
        app.split_with_text_read(ctx);
        app.views[1].view.current = 1;
        app.start_ui_script(id, "getField('log').value = 'page ' + this.pageNum;", None, None, None);
        let deadline = Instant::now() + Duration::from_secs(10);
        while app.script_pending.is_some() && Instant::now() < deadline {
            app.poll_script_dialog(ctx);
            std::thread::sleep(Duration::from_millis(5));
        }
        let log = app.session.get(id).unwrap().form.iter().find(|f| f.name == "log").unwrap().value.clone();
        assert_eq!(log, ["page 1"], "the script read the second pane's page");
        assert!(app.both_panes_refreshed(ctx));

        app.handle_js(ctx, id, JsOutput { requests: vec![pdfcraft_engine::js::Request::GoToPage(0)], ..Default::default() });
        assert_eq!(app.views[1].current(), 0, "and moves it");
    }

    /// The tab in use and its twin are both refreshed at once, so a later change of the active tab (a script opening
    /// another document) leaves no stale pane behind.
    #[test]
    fn refreshing_the_tab_in_use_refreshes_its_twin_too() {
        let ctx = &egui::Context::default();
        let mut app = PdfCraftApp::for_unit_tests();
        app.open_bytes(ctx, "link.pdf", None, linked("")).unwrap();
        let id = app.active_ids().unwrap().1;
        app.split_with_text_read(ctx);
        app.session.apply(id, pdfcraft_engine::Edit::InsertBlankPage { at: 1, width: 200.0, height: 300.0 }).unwrap();
        app.refresh_tab_in_use(ctx, id);
        assert!(app.views.iter().all(|v| v.session.texts.is_empty()), "both panes refreshed before the next frame");
    }

    /// A script's page request goes to the pane it was started in, even when the reader has since activated the other
    /// pane of the same document.
    #[test]
    fn a_script_request_goes_to_the_pane_it_started_in() {
        let ctx = &egui::Context::default();
        let mut app = PdfCraftApp::for_unit_tests();
        app.open_bytes(ctx, "link.pdf", None, linked("")).unwrap();
        let id = app.active_ids().unwrap().1;
        app.session.apply(id, pdfcraft_engine::Edit::InsertBlankPage { at: 1, width: 200.0, height: 300.0 }).unwrap();
        app.split_with_text_read(ctx);
        app.views[0].view.current = 1;
        app.views[1].view.current = 1;
        let origin = app.views[0].view_key();
        app.active = Some(1);
        app.handle_js_from(ctx, id, JsOutput { requests: vec![pdfcraft_engine::js::Request::GoToPage(0)], ..Default::default() }, origin);
        assert_eq!((app.views[0].current(), app.views[1].current()), (0, 1), "only the starting pane turned");
    }

    /// A Fill & Sign box with text typed in it, not applied yet.
    fn typed_text() -> crate::fill_sign::TypeBox {
        crate::fill_sign::TypeBox {
            page: 0,
            at: [30.0, 100.0],
            text: "Typed text".into(),
            size: 10.0,
            color: [0.0; 3],
            border: crate::fill_sign::TextBorder::NONE,
            focus: false,
        }
    }

    /// A script that only turns a layer off is no edit of the document: both panes draw their pages again all the same,
    /// and text typed in the other pane stays.
    #[test]
    fn a_layer_a_script_turns_off_is_redrawn_in_both_panes() {
        let ctx = &egui::Context::default();
        let mut app = PdfCraftApp::for_unit_tests();
        let layered = pdf_of(&[
            "<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [4 0 R] /D << /Order [4 0 R] >> >> >>".into(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>".into(),
            "<< /Type /Page /Parent 2 0 R >>".into(),
            "<< /Type /OCG /Name (Red) >>".into(),
        ]);
        app.open_bytes(ctx, "layers.pdf", None, layered).unwrap();
        let id = app.active_ids().unwrap().1;
        app.split_with_text_read(ctx);
        app.views[0].session.fill_text = Some(typed_text());
        app.start_ui_script(id, "this.getOCGs()[0].state = false;", None, None, None);
        let deadline = Instant::now() + Duration::from_secs(10);
        while app.script_pending.is_some() && Instant::now() < deadline {
            app.poll_script_dialog(ctx);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!app.session.get(id).unwrap().info.layers[0].visible, "the script turned the layer off");
        assert!(app.both_panes_refreshed(ctx));
        assert!(app.views[0].session.fill_text.is_some(), "the text typed in the other pane stays");
    }

    /// A script that turns the page of its pane and prints offers that page as the current one, even when the reader
    /// has since activated the other pane of the same document.
    #[test]
    fn a_script_prints_from_the_pane_it_started_in() {
        let ctx = &egui::Context::default();
        let mut app = PdfCraftApp::for_unit_tests();
        app.printer_source = Some(std::sync::Arc::new(Vec::new));
        app.open_bytes(ctx, "link.pdf", None, linked("")).unwrap();
        let id = app.active_ids().unwrap().1;
        // As the user adds a page, so that the first pane knows it has two.
        assert!(app.apply_edit(ctx, pdfcraft_engine::Edit::InsertBlankPage { at: 1, width: 200.0, height: 300.0 }));
        app.split_with_text_read(ctx);
        // Adding the page went to it: both panes start from the first one.
        app.views.iter_mut().for_each(|v| v.go_to_page(0));
        assert_eq!((app.views[0].current(), app.views[1].current()), (0, 0));
        app.active = Some(0);
        app.start_ui_script(id, "this.pageNum = 1; this.print();", None, None, None);
        app.active = Some(1);
        let deadline = Instant::now() + Duration::from_secs(10);
        while app.script_pending.is_some() && Instant::now() < deadline {
            app.poll_script_dialog(ctx);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(app.dialogs.is_open::<craft::print::ui::HostedPrint>());
        assert_eq!(app.print_draft.current_page, 1, "the page the script went to");
        assert_eq!((app.active, app.views[1].current()), (Some(0), 0), "in the pane it started in, not the other one");
    }

    /// A script that only reads the document leaves the other pane alone: text typed there and not applied yet stays.
    #[test]
    fn a_script_that_changes_nothing_keeps_the_text_typed_in_the_other_pane() {
        let ctx = &egui::Context::default();
        let mut app = PdfCraftApp::for_unit_tests();
        app.open_bytes(ctx, "link.pdf", None, linked("")).unwrap();
        let id = app.active_ids().unwrap().1;
        app.split_with_text_read(ctx);
        app.views[0].session.fill_text = Some(typed_text());
        app.start_ui_script(id, "var read = getField('log').value;", None, None, None);
        let deadline = Instant::now() + Duration::from_secs(10);
        while app.script_pending.is_some() && Instant::now() < deadline {
            app.poll_script_dialog(ctx);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(app.script_pending.is_none(), "the script ended");
        app.settle_panes(ctx);
        assert_eq!(app.views[0].session.fill_text.as_ref().map(|t| t.text.as_str()), Some("Typed text"));
    }

    /// Ending split view closes the pane a script was started in: the other pane, on the same page at the same zoom,
    /// takes the result, and the document's script variables are kept.
    #[test]
    fn a_script_whose_pane_closes_ends_in_the_other_pane() {
        let ctx = &egui::Context::default();
        let mut app = PdfCraftApp::for_unit_tests();
        app.open_bytes(ctx, "link.pdf", None, linked("")).unwrap();
        let id = app.active_ids().unwrap().1;
        app.session.apply(id, pdfcraft_engine::Edit::InsertBlankPage { at: 1, width: 200.0, height: 300.0 }).unwrap();
        app.split_with_text_read(ctx);
        app.start_ui_script(id, "var kept = 42; this.pageNum = 1;", None, None, None);
        app.unsplit();
        assert_eq!(app.views.len(), 1, "the second pane closed");
        let deadline = Instant::now() + Duration::from_secs(10);
        while app.script_pending.is_some() && Instant::now() < deadline {
            app.poll_script_dialog(ctx);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(app.views[0].current(), 1, "the pane left turns the page");
        assert_eq!(app.session.run_javascript(id, "kept", None).unwrap().result.as_deref(), Some("42"));
    }

    /// The tab a script was started in closes and two others of the document are left: the script prints from the one at
    /// the same place, not from the tab in use, which shows another page.
    #[test]
    fn a_script_whose_tab_closes_prints_from_the_tab_at_the_same_place() {
        let ctx = &egui::Context::default();
        let mut app = PdfCraftApp::for_unit_tests();
        app.printer_source = Some(std::sync::Arc::new(Vec::new));
        app.open_bytes(ctx, "link.pdf", None, linked("")).unwrap();
        let id = app.active_ids().unwrap().1;
        assert!(app.apply_edit(ctx, pdfcraft_engine::Edit::InsertBlankPage { at: 1, width: 200.0, height: 300.0 }));
        app.duplicate_tab(0);
        app.duplicate_tab(1);
        app.settle_panes(ctx);
        app.views.iter_mut().for_each(|v| v.go_to_page(0));
        assert_eq!((app.views.len(), app.active), (3, Some(2)));
        app.start_ui_script(id, "this.print();", None, None, None);
        app.request_close_tab(ctx, 2);
        app.active = Some(1);
        app.views[1].go_to_page(1);
        assert_eq!((app.views.len(), app.views[0].current(), app.views[1].current()), (2, 0, 1));
        let deadline = Instant::now() + Duration::from_secs(10);
        while app.script_pending.is_some() && Instant::now() < deadline {
            app.poll_script_dialog(ctx);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(app.dialogs.is_open::<craft::print::ui::HostedPrint>());
        assert_eq!((app.active, app.print_draft.current_page), (Some(0), 0));
    }

    /// The view as the link's click left it (here, another page) is the one its script is checked
    /// against: the click's own doing, so the script's result is kept, not discarded as the reader
    /// having moved on. The actions the link chains wait until the script has ended.
    #[test]
    fn a_link_script_is_kept_when_its_chain_moves_the_page() {
        let ctx = &egui::Context::default();
        let mut app = PdfCraftApp::for_unit_tests();
        app.open_bytes(ctx, "link.pdf", None, linked("getField\\('log'\\).value = 'ran';")).unwrap();
        let id = app.active_ids().unwrap().1;
        app.run_link_script(ctx, id, 0, 0, None);
        assert!(app.script_pending.is_some(), "the script started");
        app.views.iter_mut().find(|v| v.id == id).unwrap().view.current = 1;
        app.script_follows_view(id);
        let ctx = egui::Context::default();
        let deadline = Instant::now() + Duration::from_secs(10);
        while app.script_pending.is_some() && Instant::now() < deadline {
            app.poll_script_dialog(&ctx);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(app.script_pending.is_none());
        let log = app.session.get(id).unwrap().form.iter().find(|f| f.name == "log").unwrap().value.clone();
        assert_eq!(log, ["ran"]);
    }
}
