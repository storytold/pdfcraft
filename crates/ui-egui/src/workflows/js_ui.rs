//! Acrobat JavaScript in the shell: what scripts ask for (alerts, printing, navigation, links),
//! and the JavaScript console's state.

use craft::print::ui::HostedPrint;
use craft::theme::variant::Tone;
use craft::ui::notices::{NoticeEnd, PostedNotice};
use craft::ui::runtime::{frame, toast::ToastId};
use pdfcraft_engine::DocId;
use pdfcraft_engine::js::{JsOutput, Message, MessageIcon, Panel, Request};

use crate::PdfCraftApp;

/// The JavaScript console: the input and the output so far.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct JsConsole {
    pub input: String,
    pub log: Vec<String>,
}

/// One queued script failure, with the document label captured at enqueue time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScriptFailure {
    pub error: String,
    document: String,
    /// The document has a form. Without one the script was a link's or the document's own, so the notice doesn't
    /// speak of a form (#10302).
    form: bool,
}

/// Most form script messages that wait for a notice; past it, more are left out and counted, and
/// a notice says how many once the rest have been shown. One run shows at most this many (the
/// script engine's own limit), so only runs in quick succession reach it.
const MAX_WAITING_MESSAGES: usize = 100;

/// Most characters of a script's error the failure notice quotes; the console keeps it whole.
const MAX_FAILURE_CHARS: usize = 120;

/// The notice that a script failed, quoting `error` (already clipped) when it says anything: a script "in this form"
/// when the document has a `form`, else "in this document".
pub(crate) fn failure_notice(error: &str, form: bool) -> String {
    match (form, error.is_empty()) {
        (true, true) => tl!("A script in this form failed.").to_string(),
        (true, false) => crate::i18n::fmt(tl!("A script in this form failed: {error}"), &[("error", error)]),
        (false, true) => tl!("A script in this document failed.").to_string(),
        (false, false) => crate::i18n::fmt(tl!("A script in this document failed: {error}"), &[("error", error)]),
    }
}

/// The document's name as a prompt shows it: document data, so control and direction characters go and it is capped.
pub(crate) fn document_name(name: &str) -> String {
    name.chars()
        .filter(|c| !c.is_control() && !matches!(c, '\u{061c}' | '\u{200e}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        .take(160)
        .collect()
}

/// `error`'s first line, cut to [`MAX_FAILURE_CHARS`] characters with an ellipsis when longer:
/// what the failure notice quotes.
fn clip_error(error: &str) -> String {
    let line = error.trim().lines().next().unwrap_or_default().trim_end();
    let mut chars = line.chars();
    let mut out: String = chars.by_ref().take(MAX_FAILURE_CHARS).collect();
    if chars.next().is_some() || line.len() < error.trim().len() {
        out.push('…');
    }
    out
}

/// How long one frame may spend running timers that fell due together before the rest wait for
/// the next frame (#7896): about half a frame at 60 Hz, so the window keeps drawing while they
/// catch up. It is checked between runs: the first due timer always runs, and one run can still
/// take longer.
const TIMER_FRAME_BUDGET: std::time::Duration = std::time::Duration::from_millis(8);

/// The script notice on screen, so its end is known for the app's own: one message is shown at a time, each
/// when the one before it has gone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScriptShown {
    /// A script message.
    Message(ToastId),
    /// The count of messages the queue had no room for, with that count: said again if the notice was dropped
    /// before it was shown its time.
    Count(ToastId, u64),
    /// The notice that a form script failed. The error it quotes is in `script_failure_shown`, which puts it back to
    /// wait if the notice was dropped before it was shown its time. Its button opens the JavaScript console.
    Failure(ToastId),
}

impl ScriptShown {
    fn id(self) -> ToastId {
        match self {
            ScriptShown::Message(id) | ScriptShown::Count(id, _) | ScriptShown::Failure(id) => id,
        }
    }
}

/// The tone a script message's notice reads in for `icon`.
pub(crate) fn message_tone(icon: MessageIcon) -> Tone {
    match icon {
        MessageIcon::Error => Tone::Bad,
        MessageIcon::Warning => Tone::Warn,
        MessageIcon::Question | MessageIcon::Status => Tone::Info,
    }
}

/// What the user is told when a form's scripts were turned off: in a toast as it happens, then
/// on the notice bar for as long as the document is open.
pub(crate) fn scripts_off_notice() -> String {
    tl!("This form's scripts are turned off because one ran too long. Reopen the document to run them again.").to_string()
}

/// The toast's shape of the first document-script error: the JavaScript console keeps the whole
/// text, so the notice names the script and its error within one short line.
fn short_doc_error(error: &str) -> String {
    const MAX: usize = 200;
    if error.chars().count() <= MAX {
        return error.to_string();
    }
    let mut short: String = error.chars().take(MAX).collect();
    short.push('…');
    short
}

impl PdfCraftApp {
    /// Act on what scripts produced in document `id`: alerts are shown, console output goes to
    /// the console, print and page requests are carried out, links wait for the user's permission
    /// (form submissions are reported, never sent).
    pub fn handle_js(&mut self, ctx: &egui::Context, id: DocId, out: JsOutput) {
        self.handle_js_as(ctx, id, out, true);
    }

    /// [`Self::handle_js`], for output the user did not just cause: an interval timer's frame or a page's open
    /// action runs on its own, so a failure there stays a console line instead of a notice every period.
    fn handle_js_unprompted(&mut self, ctx: &egui::Context, id: DocId, out: JsOutput) {
        self.handle_js_as(ctx, id, out, false);
    }

    /// `handle_js`, saying that a script failed only when `by_user`: the output is from what the user did.
    fn handle_js_as(&mut self, ctx: &egui::Context, id: DocId, out: JsOutput, by_user: bool) {
        let view = self.views.iter().position(|v| v.id == id);
        let mut turned_off = false;
        // A script that ran away turned the form's scripts off: calculations and buttons stop
        // working, and the error is only in the console. Say so once, and bring the notice bar
        // (which keeps saying so) back if it was closed. A message of the form's own, below,
        // takes the toast's place.
        if let Some(v) = view.and_then(|i| self.views.get_mut(i))
            && !v.scripts_off_noted
            && self.session.get(id).is_some_and(|d| d.xfa_scripts_off())
        {
            v.scripts_off_noted = true;
            v.notice_dismissed = false;
            turned_off = true;
            self.notify(scripts_off_notice());
        }
        // A document-level script failed or was skipped (today, one over the 256 KiB limit):
        // say so where the user looks, not only in the JavaScript console. A field-script
        // error raises its own failure notice below. The console keeps the whole text; this notice names the
        // first error, shortened. It joins the form-message queue at the front: this run may
        // also ask to submit, whose notice takes the toast, and a notice set now would be
        // replaced before it was seen.
        let empty = out.is_empty();
        let mut alerts = out.alerts;
        if let Some(first) = out.doc_errors.first() {
            let detail = short_doc_error(first);
            let text = crate::i18n::fmt(tl!("A document script couldn't run: {detail}"), &[("detail", &detail)]);
            alerts.insert(0, Message { text, icon: MessageIcon::Error, ..Default::default() });
        }
        if empty && alerts.is_empty() {
            return;
        }
        self.js_console.log.extend(out.console.iter().cloned());
        for e in &out.errors {
            self.js_console.log.push(format!("Error: {e}"));
        }
        for r in out.requests {
            match r {
                Request::Print => {
                    if let Some(i) = view {
                        // The print dialog reads the active document throughout its lifetime.
                        // Keep the source selected; restoring the comparison tab would retarget it.
                        self.active = Some(i);
                        self.open_print();
                    }
                }
                Request::GoToPage(p) => {
                    if let Some(i) = view {
                        self.views[i].go_to_page(p);
                    }
                }
                Request::OpenDoc(path) => self.request_script_document(id, &path),
                Request::LaunchUrl(u) => self.request_document_url(&u, crate::LinkOrigin::Script),
                Request::Submit(u) => self.notify_fmt(
                    "The form asks to be submitted to {u}; PdfCraft doesn't send form data. Save the document to keep your entries.",
                    &[("u", &u)],
                ),
                Request::SaveAs => {
                    if let Some(i) = view {
                        self.save_view(ctx, i, crate::SaveTarget::As);
                    }
                }
                Request::OpenAttachment { name, open } => self.open_script_attachment(ctx, id, &name, open),
                Request::ShowPanel(p) => {
                    let panel = match p {
                        Panel::Bookmarks => crate::RightPanel::Bookmarks,
                        Panel::Pages => crate::RightPanel::Pages,
                        Panel::Attachments => crate::RightPanel::Attachments,
                        Panel::Signatures => crate::RightPanel::Signatures,
                        Panel::Layers => crate::RightPanel::Layers,
                    };
                    // Show/Hide: a panel already showing closes.
                    self.set_right((self.right() != Some(panel)).then_some(panel));
                }
                Request::Zoom(z) => {
                    if let Some(i) = view {
                        self.views[i].view.zoom = z / 100.0;
                        self.views[i].view.fit = craft::pages::Fit::None;
                    }
                }
                Request::Highlight(on) => self.script_highlight(id, on),
                Request::Focus(name) => self.focus_script_field(id, view, &name, None),
                Request::FocusField { name, object_id } => self.focus_script_field(id, view, &name, Some(object_id)),
                // The engine applies these with the script's other changes (resets, templates).
                Request::Beep | Request::Reset(_) | Request::SpawnTemplate { .. } | Request::SetTemplateHidden { .. } => {}
            }
        }
        self.show_script_messages(alerts);
        // A failing script otherwise leaves only a console line, and the button or field just looks broken: say so
        // once for what the user did, however many scripts failed, after what they showed. Not while the console is
        // open (its log shows the error), nor when the scripts were just turned off (said above, and the error is
        // why). A document script's error is the document-script notice's to say, so it is skipped here.
        if by_user
            && !turned_off
            && self.js_dialog != Some(crate::JsDialog::Console)
            && let Some(e) = out.errors.iter().find(|e| !out.doc_errors.contains(e))
        {
            let document = self.session.get(id).map(|d| document_name(&d.name)).unwrap_or_default();
            let form = self.session.get(id).is_some_and(|d| !d.form.is_empty());
            self.note_script_failure(ctx, e, document, form);
        }
    }

    /// Say in a notice that a form script failed with `error`, quoted clipped, with a button to the JavaScript
    /// console. It waits, like a script message, for the one on screen and the messages ahead of it; one waits at
    /// most, the latest action's. When a failure notice is on screen and nothing waits, this one takes its place, so
    /// failures in a row are one notice.
    pub fn note_script_failure(&mut self, ctx: &egui::Context, error: &str, document: String, form: bool) {
        self.script_failure = Some(ScriptFailure { error: clip_error(error), document, form });
        if let Some(ScriptShown::Failure(shown)) = self.script_shown
            && self.script_messages.is_empty()
            && self.script_messages_dropped == 0
        {
            self.notices.remove(ctx, shown);
            self.script_shown = None;
        }
        if self.script_shown.is_none() {
            self.next_script_message(ctx);
        }
    }

    fn focus_script_field(&mut self, id: DocId, view: Option<usize>, name: &str, object_id: Option<u64>) {
        if let Some(i) = view
            && let Some(f) = self.session.get(id).and_then(|d| {
                d.form.iter().find(|f| object_id.map_or_else(|| f.name == name, |key| pdfcraft_engine::js::field_object_id(f.obj) == key))
            })
            && let Some((wi, widget)) = f.widgets.iter().enumerate().find(|(_, w)| !w.hidden && w.page.is_some())
        {
            let page = widget.page.unwrap_or(0);
            if self.views[i].page_screen_rect(page).is_none() {
                self.views[i].go_to_page(page);
            }
            self.views[i].session.forms.focus = Some(crate::forms_ui::open_focus(f, wi));
        }
    }

    /// Show form script messages `messages` in order, each as a notice with its title and tone.
    /// The first is posted on the next pass ([`Self::script_tick`]) when no script notice is on
    /// screen; otherwise it waits, like the rest, for the one shown to end ([`Self::script_notice_ended`]).
    pub fn show_script_messages(&mut self, messages: Vec<Message>) {
        let room = MAX_WAITING_MESSAGES.saturating_sub(self.script_messages.len());
        let left_out = u64::try_from(messages.len().saturating_sub(room)).unwrap_or(u64::MAX);
        self.script_messages_dropped = self.script_messages_dropped.saturating_add(left_out);
        self.script_messages.extend(messages.into_iter().take(room));
    }

    /// A form button's `exportDataObject`: the attached file `name` (its key in the document's
    /// embedded files, else its file name), opened in a new tab when the script asks to open a
    /// PDF, and otherwise offered to save. Other files aren't launched in other programs.
    fn open_script_attachment(&mut self, ctx: &egui::Context, id: DocId, name: &str, open: bool) {
        let Some(doc) = self.session.get(id) else { return };
        let keyed = |a: &pdfcraft_render::Attachment| matches!(&a.source, pdfcraft_render::AttachmentSource::Document { key } if key == name);
        let index = doc.info.attachments.iter().position(keyed).or_else(|| doc.info.attachments.iter().position(|a| a.name == name));
        let Some(i) = index else {
            // The name is the form's own text: shortened, as file names are elsewhere.
            let shown = crate::dialogs::shorten_middle(name, 80);
            self.notify_fmt("The form asks for the attached file {name}, which this document doesn't have.", &[("name", &shown)]);
            return;
        };
        // Whether it is a PDF is decided by its bytes, not its name (`attachment_action`).
        self.attachment_action(ctx, id, i, open);
    }

    /// A form's script turned field highlighting on or off (`app.runtimeHighlight`): as the
    /// Highlight fields button does, for document `id` and the next ones.
    pub(crate) fn script_highlight(&mut self, id: DocId, on: bool) {
        if let Some(v) = self.views.iter_mut().find(|v| v.id == id) {
            v.session.highlight_fields = on;
        }
        self.highlight_fields = on;
        self.session.set_field_highlight(on);
    }

    /// Post the next waiting script message, or, once none waits, a notice of how many the queue had
    /// no room for. False when there is neither.
    pub fn next_script_message(&mut self, ctx: &egui::Context) -> bool {
        let Some(m) = self.script_messages.pop_front() else {
            // Every message the queue held has been shown: say how many it had no room for.
            if self.script_messages_dropped == 0 {
                let Some(failure) = self.script_failure.take() else { return false };
                // The console was opened while it waited: its log shows the error.
                if self.js_dialog == Some(crate::JsDialog::Console) {
                    return false;
                }
                let text = failure_notice(&failure.error, failure.form);
                let text = if failure.document.is_empty() {
                    text
                } else {
                    crate::i18n::fmt(tl!("{notice} — Document: {name}"), &[("notice", &text), ("name", &failure.document)])
                };
                let notice = PostedNotice::new(text).tone(Tone::Bad).action(tl!("JavaScript Console"));
                let Some(id) = self.notices.post(ctx, &notice, &[]) else { return false };
                self.script_shown = Some(ScriptShown::Failure(id));
                self.script_failure_shown = Some(failure);
                return true;
            }
            let n = std::mem::take(&mut self.script_messages_dropped);
            let text = crate::i18n::trn(
                crate::i18n::current(),
                n,
                "{n} more message from the form's scripts was left out.",
                "{n} more messages from the form's scripts were left out.",
            );
            let Some(id) = self.notices.post(ctx, &PostedNotice::new(text.to_string()), &[]) else { return false };
            self.script_shown = Some(ScriptShown::Count(id, n));
            return true;
        };
        let notice = match m.title.as_ref().filter(|title| !title.is_empty()) {
            Some(title) => PostedNotice::new(title.clone()).message(m.text.clone()),
            None => PostedNotice::new(m.text.clone()),
        }
        .tone(message_tone(m.icon));
        match self.notices.post(ctx, &notice, &[]) {
            Some(id) => {
                self.script_shown = Some(ScriptShown::Message(id));
                true
            }
            // Nothing silences a script message, so this does not happen; the next one takes its place.
            None => self.next_script_message(ctx),
        }
    }

    /// A notice ended: when it is the script notice on screen, the next message is posted. A count notice or a
    /// failure notice the card limit dropped before its time is said again; a failure notice's button opens the
    /// JavaScript console.
    pub(crate) fn script_notice_ended(&mut self, ctx: &egui::Context, end: &NoticeEnd) {
        let (NoticeEnd::Closed(id) | NoticeEnd::Expired(id) | NoticeEnd::Dropped(id) | NoticeEnd::Action(id) | NoticeEnd::Silenced { id, .. }) = end
        else {
            return;
        };
        let Some(shown) = self.script_shown.filter(|shown| shown.id() == *id) else { return };
        self.script_shown = None;
        let failure = self.script_failure_shown.take();
        // A failure notice the card limit dropped before its time waits again, unless a newer one does.
        if let (ScriptShown::Failure(_), NoticeEnd::Dropped(_), Some(failure)) = (shown, end, failure) {
            self.script_failure.get_or_insert(failure);
        }
        if matches!((shown, end), (ScriptShown::Failure(_), NoticeEnd::Action(_))) {
            crate::workflows::js_dialogs::open_console(self);
        }
        if let ScriptShown::Count(_, n) = shown
            && matches!(end, NoticeEnd::Dropped(_))
        {
            self.script_messages_dropped = self.script_messages_dropped.saturating_add(n);
        }
        self.next_script_message(ctx);
    }

    /// Each frame: the live scripts of the document being read (#169). Its page's open actions
    /// run when the page changes (after the close actions of the page it was at), and its timers
    /// when they fall due, such as an animation's frames (LaTeX `animate`). Only the active tab
    /// runs: an animation in another tab waits until its tab shows again.
    pub(crate) fn script_tick(&mut self, ctx: &egui::Context) {
        // The web backend can still deliver frames while the browser tab is hidden. Leave
        // script output queued and the page and interval clocks untouched until it is visible.
        if ctx.input(|i| i.viewport().occluded == Some(true))
            && craft::ui::runtime::windows::WindowHost::of(ctx).shell().runtime == craft::host::target::Runtime::Web
        {
            // A hidden tab runs no scripts or timers, but a pending timer needs a bounded poll so
            // the first visible frame resumes it; an idle tab schedules nothing.
            if let Some((_, id)) = self.active_ids()
                && self.session.next_timer(id).is_some()
            {
                frame::request_repaint_after(ctx, 0.25);
            }
            return;
        }
        if let Some((_, id)) = self.active_ids() {
            let out = self.session.take_js_output(id);
            self.handle_js(ctx, id, out);
        }
        // A message queued before the window had a context is posted on the first pass.
        if self.script_shown.is_none() && (!self.script_messages.is_empty() || self.script_failure.is_some()) {
            // Requests from the same script may already have queued notices; post those first.
            crate::notices::post_queued(self, ctx);
            self.next_script_message(ctx);
        }
        // Nothing acts on the document under a dialog or prompt (`modal_open`): page actions and
        // timers wait, and an interval that fell behind runs once when it closes.
        if self.modal_open() {
            return;
        }
        // So did the rest of a text field's Mouse Up scripts, held by the Print dialog (#8685). Another document in
        // front by now ends them, as it ends a script that runs.
        if let Some((id, field, identity, scripts, front)) = self.mouse_up_waiting.take()
            && self.active_ids().is_some_and(|(_, now)| now == id || now == front)
        {
            self.run_mouse_up_scripts(ctx, id, &field, identity, scripts, front);
            // What they started or opened is seen to on the next frame, which no input may bring.
            frame::request_repaint_after(ctx, 0.0);
            return;
        }
        let Some((i, id)) = self.active_ids() else { return };
        let now_ms = ctx.input(|input| input.time) * 1000.0;
        let page = self.views[i].current();
        let started = web_time::Instant::now();
        let mut within_frame = || started.elapsed() < TIMER_FRAME_BUDGET;
        // The page's actions, then its timers, if what the actions asked for left the viewer as it
        // was: a page they went to runs its close and open actions (next frame) before any timer,
        // and a dialog they opened holds the timers too.
        for timers in [false, true] {
            if timers && (self.modal_open() || self.active_ids() != Some((i, id)) || self.views[i].current() != page) {
                frame::request_repaint_after(ctx, 0.0);
                break;
            }
            // The field being edited as it was, so a script changing it shows in its editor while
            // a draft the user already typed into is kept (as `run_field_triggers` does).
            let before: Option<(String, Vec<String>)> = self.views[i].session.forms.focus.as_ref().and_then(|e| {
                crate::forms_ui::focused_field(e, &self.session.get(id)?.form).map(|f| (crate::forms_ui::draft_text(f), f.value.clone()))
            });
            let run = if timers {
                self.session.run_timers_while(id, now_ms, pdfcraft_engine::MAX_TIMER_RUNS, &mut within_frame)
            } else {
                self.session.show_page(id, page, now_ms)
            };
            if run.is_empty() {
                continue;
            }
            if run.edited {
                if let Some(info) = self.session.get(id).map(|d| d.info.clone()) {
                    self.views[i].document_changed(ctx, &info);
                }
                if let Some(before) = &before
                    && let Some(draft) = self.views[i].session.forms.focus.as_mut()
                    && let Some(f) = self.session.get(id).and_then(|d| crate::forms_ui::focused_field(draft, &d.form))
                {
                    crate::forms_ui::refresh_draft(draft, (&before.0, &before.1), (crate::forms_ui::draft_text(f), &f.value));
                }
            } else if run.layers {
                self.views[i].invalidate_content();
            } else {
                for p in &run.pages {
                    self.views[i].page_changed(*p);
                }
            }
            self.handle_js_unprompted(ctx, id, run.output);
            frame::request_repaint_after(ctx, 0.0);
        }
        if let Some(at) = self.session.next_timer(id) {
            let wait = ((at - now_ms) / 1000.0).clamp(0.0, 3600.0);
            frame::request_repaint_after(ctx, wait);
        }
    }

    /// Run document `id`'s catalog JavaScript for `event` (Will Save before a save, Will Print
    /// before printing) and show what it said. What it changed is part of what is saved or
    /// printed. A failing script is reported and the save or print still goes ahead.
    pub(crate) fn run_document_actions(&mut self, ctx: &egui::Context, id: DocId, event: pdfcraft_engine::js::DocumentScriptEvent) {
        let before = self.session.get(id).map(|d| d.edit_generation());
        let out = self.session.run_document_actions(id, event);
        if self.session.get(id).map(|d| d.edit_generation()) != before
            && let Some(i) = self.views.iter().position(|v| v.id == id)
            && let Some(info) = self.session.get(id).map(|d| d.info.clone())
        {
            self.views[i].document_changed(ctx, &info);
        }
        if !out.is_empty() {
            self.handle_js(ctx, id, out);
        }
    }

    /// Add to `out`, what a script run in document `id` just produced, the output its changes set off (calculations,
    /// validations) after it, so one action makes one failure notice however the two arrive.
    pub(crate) fn append_set_off_output(&mut self, id: DocId, out: &mut JsOutput) {
        let then = self.session.take_js_output(id);
        out.alerts.extend(then.alerts);
        out.console.extend(then.console);
        out.requests.extend(then.requests);
        out.errors.extend(then.errors);
        out.doc_errors.extend(then.doc_errors);
    }

    /// Run a push button's JavaScript (its Mouse Up action).
    pub fn run_button_script(&mut self, ctx: &egui::Context, id: DocId, field: &str, script: &str) {
        self.run_button_script_target(ctx, id, field, None, script);
    }
    /// Run the action of the exact clicked button, preserving legacy name-only entry points.
    pub fn run_button_script_target(&mut self, ctx: &egui::Context, id: DocId, field: &str, identity: Option<u64>, script: &str) {
        // A script reads the fields: include what's still being typed in one (#166).
        if !self.commit_form_typing(ctx) {
            return;
        }
        // On a worker, so its questions can be asked: an XFA button's click too (#4291).
        #[cfg(not(target_arch = "wasm32"))]
        self.start_ui_script(id, script, Some(field), identity);
        // The web build has no worker: the script runs here, and nobody can be asked.
        #[cfg(target_arch = "wasm32")]
        self.run_script_here(ctx, id, field, identity, script);
    }

    /// Run a clicked field's script on this thread, as the web build does. What it writes to the
    /// field being edited shows in its editor, as after a script on the worker: left stale, the
    /// editor's text would go back into the field at the next commit, which the next script of a
    /// Mouse Up chain starts with (#8685).
    #[cfg(any(target_arch = "wasm32", test))]
    fn run_script_here(&mut self, ctx: &egui::Context, id: DocId, field: &str, identity: Option<u64>, script: &str) {
        let before = self.session.get(id).map(|d| d.form.clone());
        match self.session.run_javascript_target(id, script, Some(field), identity) {
            Ok(o) => {
                if let Some(i) = self.views.iter().position(|v| v.id == id)
                    && let Some(info) = self.session.get(id).map(|d| d.info.clone())
                {
                    self.views[i].document_changed(ctx, &info);
                }
                if let (Some(before), Some(doc)) = (before, self.session.get(id)) {
                    crate::editing::refresh_open_form_drafts(&mut self.views, id, &before, &doc.form);
                }
                let mut out = JsOutput {
                    alerts: o.alerts,
                    console: o.console,
                    requests: o.requests,
                    errors: o.error.into_iter().chain(o.doc_errors.iter().cloned()).collect(),
                    doc_errors: o.doc_errors,
                };
                self.append_set_off_output(id, &mut out);
                self.handle_js(ctx, id, out);
            }
            Err(e) => self.notify_fmt("{field}: {e}", &[("field", field), ("e", &e.to_string())]),
        }
    }

    /// Run the JavaScript a click on text field `field`'s widget runs, `scripts` in order (#8685):
    /// its Mouse Up action's, then that of each action chained after it, as its Mouse Up event
    /// runs them. Each runs as a push button's script does, so its questions are asked, and the
    /// next waits for it, and for the Print dialog when it asked for that. When it opened another
    /// document, the next runs behind that one: `front`, which is `id` itself for the click. Nothing
    /// follows a script that doesn't start (the typing was refused, another script is active,
    /// JavaScript is off) or whose run is dropped.
    pub(crate) fn run_mouse_up_scripts(&mut self, ctx: &egui::Context, id: DocId, field: &str, identity: u64, scripts: Vec<String>, front: DocId) {
        // The Print dialog shows and prints the active document, as it is, until it closes. These scripts could open
        // another or change this one, so they wait, as a page's actions do under a dialog (`script_tick`).
        let wait = self.dialogs.is_open::<HostedPrint>();
        // A Reload pressed while the script before ran comes first. It drops them when it replaces the document.
        #[cfg(not(target_arch = "wasm32"))]
        let wait = wait || self.reload_request == Some(id);
        if wait {
            self.mouse_up_waiting = Some((id, field.to_owned(), identity, scripts, front));
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let mut scripts = scripts.into_iter();
            let Some(script) = scripts.next() else { return };
            if !self.commit_typing_for_script(ctx, id) {
                return;
            }
            let rest: Vec<String> = scripts.collect();
            let then = (!rest.is_empty()).then(|| -> crate::script_dialog::ScriptThen {
                let field = field.to_owned();
                Box::new(move |app: &mut PdfCraftApp, ctx: &egui::Context| {
                    let front = app.active_ids().map_or(id, |(_, front)| front);
                    app.run_mouse_up_scripts(ctx, id, &field, identity, rest, front);
                })
            });
            self.start_script_with(id, |s| s.start_javascript_target(id, &script, Some(field), Some(identity)), front, then);
        }
        #[cfg(target_arch = "wasm32")]
        self.run_mouse_up_scripts_here(ctx, id, field, identity, scripts);
    }

    /// [`Self::run_mouse_up_scripts`] in the web build, which runs each script here, in turn.
    #[cfg(any(target_arch = "wasm32", test))]
    fn run_mouse_up_scripts_here(&mut self, ctx: &egui::Context, id: DocId, field: &str, identity: u64, scripts: Vec<String>) {
        let mut scripts = scripts.into_iter();
        while let Some(script) = scripts.next() {
            if !self.commit_typing_for_script(ctx, id) {
                return;
            }
            // The engine checks these before it runs a script. Its error alone doesn't tell a script that never
            // started, which ends the chain, from one that ran and was refused, which doesn't.
            let clicked = |f: &pdfcraft_engine::FormField| f.name == field && pdfcraft_engine::js::field_object_id(f.obj) == identity;
            let starts = self.session.javascript() && self.session.get(id).is_some_and(|d| d.form.iter().any(clicked));
            self.run_script_here(ctx, id, field, Some(identity), &script);
            if !starts {
                return;
            }
            if self.dialogs.is_open::<HostedPrint>() {
                let front = self.active_ids().map_or(id, |(_, front)| front);
                return self.run_mouse_up_scripts(ctx, id, field, identity, scripts.collect(), front);
            }
        }
    }

    /// Commit what's still being typed in document `id`, whose fields a Mouse Up script is about to read (#166). A
    /// script before it may have brought another document to the front: that one keeps its typing, and stays there (#8685).
    fn commit_typing_for_script(&mut self, ctx: &egui::Context, id: DocId) -> bool {
        let Some((front, _)) = self.active_ids().filter(|(_, front)| *front != id) else { return self.commit_form_typing(ctx) };
        let committed = self.commit_typing_in(ctx, id);
        // A field that refused its value has brought its document forward, to be seen.
        if committed {
            self.active = Some(front);
        }
        committed
    }

    /// `app.openDoc(path)`: resolve the path against document `id`'s folder (no file is touched)
    /// and ask before opening it, as for a link to another PDF given by an absolute path; a script
    /// never opens a file unasked. A request while another link waits for an answer is dropped,
    /// as a link's is (#2081).
    #[cfg(not(target_arch = "wasm32"))]
    fn request_script_document(&mut self, id: DocId, path: &str) {
        if self.pending_remote_link.is_some() || self.pending_link.is_some() {
            return;
        }
        let source = self.session.get(id).and_then(|d| d.path.clone());
        match pdfcraft_engine::js::resolve_javascript_document_path(source.as_deref().map(std::path::Path::new), path) {
            Ok(path) => {
                self.pending_remote_link =
                    Some(crate::PendingRemoteLink { source: id, path, destination: pdfcraft_render::RemoteDestination::Default })
            }
            Err(e) => self.notify_fmt("Couldn't follow linked PDF: {reason}", &[("reason", &e.to_string())]),
        }
    }
    #[cfg(target_arch = "wasm32")]
    fn request_script_document(&mut self, _id: DocId, _path: &str) {
        self.notify_tr("Local cross-PDF links require the desktop app");
    }

    /// Run the JavaScript action of link `index` on page `page` (0-based; its place in the page's
    /// annotations), clicked in document `id` (#2081). A failed script changes nothing.
    pub fn run_link_script(&mut self, ctx: &egui::Context, id: DocId, page: usize, index: usize) {
        if !self.commit_form_typing(ctx) {
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.start_link_script(id, page, index);
        }
        // Script getters read the clicked view's zoom, page and field highlight, as on the
        // desktop, where starting the script sets them.
        #[cfg(target_arch = "wasm32")]
        if let Some(view) = self.views.iter().find(|v| v.id == id) {
            let (zoom, current, highlight) = (view.zoom(), view.current(), view.session.highlight_fields);
            self.session.set_javascript_view(id, zoom * 100.0, highlight, current);
        }
        #[cfg(target_arch = "wasm32")]
        match self.session.run_link_javascript(id, page, index, &[]) {
            Ok(o) => {
                if let Some(i) = self.views.iter().position(|v| v.id == id)
                    && let Some(info) = self.session.get(id).map(|d| d.info.clone())
                {
                    self.views[i].document_changed(ctx, &info);
                }
                let out = JsOutput {
                    alerts: o.alerts,
                    console: o.console,
                    requests: o.requests,
                    errors: o.error.into_iter().chain(o.doc_errors.iter().cloned()).collect(),
                    doc_errors: o.doc_errors,
                };
                self.handle_js(ctx, id, out);
            }
            Err(e) => self.notify(e.to_string()),
        }
    }

    /// Prepare a form ▸ detect fields from the page's blanks, lines and boxes.
    pub fn detect_fields(&mut self, ctx: &egui::Context) {
        let Some((i, id)) = self.active_ids() else { return };
        match self.session.auto_detect_fields(id, &[]) {
            Ok(names) if names.is_empty() => self.notify_tr("No form fields were detected"),
            Ok(names) => {
                if let Some(info) = self.session.get(id).map(|d| d.info.clone()) {
                    self.views[i].document_changed(ctx, &info);
                }
                if names.len() == 1 {
                    self.notify_tr("Detected 1 form field");
                } else {
                    self.notify_fmt("Detected {n} form fields", &[("n", &names.len().to_string())]);
                }
            }
            Err(e) => self.notify_error(e),
        }
    }

    /// The console's Run: evaluate the input in the active document.
    pub fn run_console(&mut self, ctx: &egui::Context) {
        let Some((i, id)) = self.active_ids() else { return };
        let script = self.js_console.input.clone();
        if script.trim().is_empty() {
            return;
        }
        self.js_console.log.push(format!("> {}", script.trim()));
        match self.session.run_javascript(id, &script, None) {
            Ok(o) => {
                if let Some(info) = self.session.get(id).map(|d| d.info.clone()) {
                    self.views[i].document_changed(ctx, &info);
                }
                let (error, result) = (o.error.clone(), o.result.clone());
                let out = JsOutput { alerts: o.alerts, console: o.console, requests: o.requests, errors: Vec::new(), doc_errors: Vec::new() };
                self.handle_js(ctx, id, out);
                match error {
                    Some(e) => self.js_console.log.push(format!("Error: {e}")),
                    None => self.js_console.log.extend(result),
                }
            }
            Err(e) => self.js_console.log.push(format!("Error: {e}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The failure notice quotes an error's first line, cut at a character (not a byte) past
    /// the limit, with an ellipsis whenever something was left out, and says no quote at all
    /// for an error that is only blank.
    #[test]
    fn a_failure_notice_quotes_the_first_line_clipped() {
        assert_eq!(clip_error("  ReferenceError: x is not defined \n"), "ReferenceError: x is not defined");
        assert_eq!(clip_error("TypeError: boom\n    at line 2"), "TypeError: boom…");
        let long = "é".repeat(MAX_FAILURE_CHARS + 5);
        let clipped = clip_error(&long);
        assert_eq!(clipped.chars().count(), MAX_FAILURE_CHARS + 1);
        assert!(clipped.ends_with('…') && clipped.starts_with('é'));
        assert_eq!(clip_error(&"x".repeat(MAX_FAILURE_CHARS)), "x".repeat(MAX_FAILURE_CHARS), "at the limit nothing is cut");
        assert_eq!(clip_error(" \n "), "");
        assert_eq!(failure_notice("", true), "A script in this form failed.");
        assert_eq!(failure_notice("TypeError: boom", true), "A script in this form failed: TypeError: boom");
        assert_eq!(failure_notice("", false), "A script in this document failed.");
    }
}

#[cfg(test)]
mod doc_error_notice_tests {
    use super::*;

    /// The off texts are drawn by the app's own faces. Opening the console with JavaScript off
    /// crashed when no installed face had its arrow (`PDFCRAFT_SYSTEM_FONTS=0`, or a system
    /// without one): egui 0.37 panics on a missing glyph. Checked against the bundled faces
    /// only, so an installed face that happens to have the character can't hide it (#5880).
    #[test]
    fn the_javascript_off_texts_have_glyphs_in_the_bundled_faces() {
        crate::i18n::set_current(crate::i18n::Lang::EN);
        let mut fonts = egui::epaint::text::Fonts::new(
            egui::epaint::text::TextOptions::default(),
            crate::fonts::ui_fonts(crate::i18n::Lang::EN).stack().flat_definitions(),
        );
        let note = crate::workflows::js_dialogs::javascript_off_note();
        assert!(fonts.has_glyphs(&egui::FontId::proportional(11.0), note), "a bundled face draws every character of {note:?}");
        // The console draws the engine's own message in monospace (js_dialogs): the same arrow
        // must be there too (#9939). The message is taken from the engine so it cannot go stale.
        let mut session = pdfcraft_engine::Session::new();
        let bytes = session.create_blank(200.0, 300.0, 1).unwrap();
        let id = session.open("off.pdf", None, bytes, None).unwrap();
        session.set_javascript(false);
        let pdfcraft_engine::EditError::Invalid(msg) = session.run_javascript(id, "1 + 1;", None).unwrap_err() else { panic!("expected Invalid") };
        let message = format!("Error: {msg}");
        assert!(fonts.has_glyphs(&egui::FontId::monospace(12.0), &message), "a bundled monospace face draws every character of {message:?}");
    }

    /// A native app with a visible synthetic blank document and no renderer.
    fn app(ctx: &egui::Context) -> (PdfCraftApp, DocId) {
        let mut app = PdfCraftApp::for_unit_tests();
        app.set_option(ctx, "language", "en").unwrap();
        let bytes = app.session.create_blank(200.0, 300.0, 1).unwrap();
        app.open_bytes(ctx, "synthetic.pdf", None, bytes.to_vec()).unwrap();
        let id = app.active_ids().unwrap().1;
        app.posted_notices.clear();
        (app, id)
    }

    /// A document-level script that failed or was skipped (today, one over the 256 KiB
    /// limit) is queued as a notice naming the script and its error; an ordinary field-script
    /// error raises the failure notice instead, not a queued message. The console keeps the error either way,
    /// and an empty frame queues nothing more.
    #[test]
    fn a_failed_document_script_is_queued_but_a_field_error_raises_the_failure_notice() {
        let ctx = egui::Context::default();
        let (mut app, id) = app(&ctx);
        app.handle_js(&ctx, id, JsOutput { errors: vec!["TypeError: can't access property".into()], ..Default::default() });
        assert!(app.script_messages.is_empty(), "a field-script error is not a queued message");
        assert!(app.script_failure.is_some() || app.script_shown.is_some(), "a field-script error raises the failure notice");
        assert!(app.js_console.log.iter().any(|l| l.contains("can't access property")), "{:?}", app.js_console.log);
        let detail = "document script 1: the script is too long (270 KiB; the limit is 256 KiB)";
        app.handle_js(&ctx, id, JsOutput { errors: vec![detail.into()], doc_errors: vec![detail.into()], ..Default::default() });
        assert_eq!(app.script_messages.len(), 1, "{:?}", app.script_messages);
        let message = &app.script_messages[0];
        assert_eq!(message.icon, MessageIcon::Error);
        assert!(message.text.contains("A document script couldn't run"), "{}", message.text);
        assert!(message.text.contains(detail), "{}", message.text);
        assert!(app.js_console.log.iter().any(|l| l.contains(detail)), "{:?}", app.js_console.log);
        app.handle_js(&ctx, id, JsOutput::default());
        assert_eq!(app.script_messages.len(), 1, "an empty frame repeats nothing");
    }

    /// #7382: a failed document script's notice is not lost when the same output also asks to
    /// submit: the submit notice is posted now and the error follows in the queue.
    #[test]
    fn a_document_script_error_waits_for_the_runs_submit_notice() {
        let ctx = egui::Context::default();
        let (mut app, id) = app(&ctx);
        let detail = "document script 1: TypeError: boom";
        app.handle_js(
            &ctx,
            id,
            JsOutput { doc_errors: vec![detail.into()], requests: vec![Request::Submit("https://example.test/form".into())], ..Default::default() },
        );
        assert_eq!(app.posted_notices.len(), 1, "the submit notice is posted at once: {:?}", app.posted_notices);
        assert_eq!(app.script_messages.len(), 1, "the error notice waits its turn");
        assert!(app.script_messages[0].text.contains("document script"), "{:?}", app.script_messages);
        assert!(app.script_messages[0].text.contains("boom"), "{:?}", app.script_messages);
    }

    /// A failing interval timer (or page open action) runs by itself: every period's error stays a console
    /// line and posts no failure notice, while the same error from a button click does.
    #[test]
    fn a_failing_timer_raises_no_failure_notice_but_a_failing_click_does() {
        let ctx = egui::Context::default();
        let (mut app, id) = app(&ctx);
        let failing = || JsOutput { errors: vec!["ReferenceError: tick is not defined".into()], ..Default::default() };
        for _ in 0..4 {
            app.handle_js_unprompted(&ctx, id, failing());
            app.script_tick(&ctx);
        }
        assert!(app.script_failure.is_none() && app.script_shown.is_none(), "no notice for timer runs");
        assert!(app.posted_notices.is_empty(), "{:?}", app.posted_notices);
        assert!(app.js_console.log.iter().any(|l| l.contains("tick is not defined")), "{:?}", app.js_console.log);
        app.handle_js(&ctx, id, failing());
        assert!(app.script_failure.is_some() || app.script_shown.is_some(), "a click's failure is said");
    }

    /// #10302: a script failing in a document with no form (a link's script in a plain PDF) is said to be the
    /// document's, not a form's.
    #[test]
    fn a_failing_script_in_a_document_without_a_form_is_not_called_a_forms() {
        let ctx = egui::Context::default();
        let (mut app, id) = app(&ctx);
        assert!(app.session.get(id).is_some_and(|d| d.form.is_empty()), "the blank document has no form");
        app.handle_js(&ctx, id, JsOutput { errors: vec!["ReferenceError: go is not defined".into()], ..Default::default() });
        app.script_tick(&ctx);
        let failure = app.script_failure_shown.as_ref().or(app.script_failure.as_ref()).expect("the click's failure is said");
        let notice = failure_notice(&failure.error, failure.form);
        assert_eq!(notice, "A script in this document failed: ReferenceError: go is not defined");
    }

    /// A failure that waited while the console was opened is not posted: the console's log shows the error.
    #[test]
    fn a_waiting_failure_is_skipped_once_the_console_is_open() {
        let ctx = egui::Context::default();
        let (mut app, id) = app(&ctx);
        app.script_shown = None;
        app.script_failure = Some(ScriptFailure { error: "boom".into(), document: String::new(), form: true });
        app.js_dialog = Some(crate::JsDialog::Console);
        let _ = id;
        assert!(!app.next_script_message(&ctx));
        assert!(app.script_failure.is_none() && app.script_shown.is_none() && app.posted_notices.is_empty());
    }

    #[test]
    fn a_valid_document_shows_nothing() {
        let ctx = egui::Context::default();
        let (mut app, id) = app(&ctx);
        app.handle_js(&ctx, id, JsOutput::default());
        assert!(app.posted_notices.is_empty());
        assert!(app.script_messages.is_empty());
        assert!(app.js_console.log.is_empty());
    }
}

#[cfg(test)]
mod script_here_tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// An app with a one-page document whose only field is the text field `t`, and that field's identity.
    fn app(ctx: &egui::Context) -> (PdfCraftApp, DocId, u64) {
        let mut app = PdfCraftApp::for_unit_tests();
        let bytes = app.session.create_blank(200.0, 300.0, 1).unwrap();
        app.open_bytes(ctx, "synthetic.pdf", None, bytes.to_vec()).unwrap();
        let id = app.active_ids().unwrap().1;
        let field = pdfcraft_engine::Edit::AddField {
            page: 0,
            rect: [20.0, 20.0, 120.0, 40.0],
            kind: pdfcraft_engine::NewField::Text { multiline: false },
            name: Some("t".into()),
        };
        app.session.apply(id, field).unwrap();
        let identity = pdfcraft_engine::js::field_object_id(app.session.get(id).unwrap().form[0].obj);
        (app, id, identity)
    }

    fn chain(scripts: &[&str]) -> Vec<String> {
        scripts.iter().map(|script| (*script).to_owned()).collect()
    }

    /// A text field's Mouse Up chain as the web build runs it: when one script focuses a field and
    /// the next writes it, the one after them reads that value, not the text its editor opened
    /// with (#8685).
    #[test]
    fn a_chain_run_here_keeps_a_value_written_to_the_field_being_edited() {
        let ctx = egui::Context::default();
        let (mut app, id, identity) = app(&ctx);
        let scripts = chain(&["getField('t').setFocus();", "getField('t').value = 'new';", "getField('t').value += '!';"]);
        app.run_mouse_up_scripts_here(&ctx, id, "t", identity, scripts);
        assert_eq!(app.session.get(id).unwrap().form[0].value, ["new!"]);
    }

    /// As on the desktop, a chain run here ends at a script that doesn't start, which says why once, and goes on
    /// after one that ran and was refused (#8685).
    #[test]
    fn a_chain_run_here_ends_at_a_script_that_does_not_start() {
        let ctx = egui::Context::default();
        let (mut app, id, identity) = app(&ctx);
        // The document doesn't have the field any more (a full save gives its objects new numbers), or JavaScript is off.
        for (identity, javascript) in [(identity ^ 1, true), (identity, false)] {
            app.session.set_javascript(javascript);
            app.posted_notices.clear();
            app.run_mouse_up_scripts_here(&ctx, id, "t", identity, chain(&["1;", "2;", "3;"]));
            assert_eq!(app.posted_notices.len(), 1, "{:?}", app.posted_notices);
        }
        app.session.set_javascript(true);
        // More resets than one script may ask for: it runs, and its changes are refused.
        let refused = "for (var i = 0; i < 100; i++) this.resetForm();";
        app.run_mouse_up_scripts_here(&ctx, id, "t", identity, chain(&[refused, "getField('t').value = 'next';"]));
        assert_eq!(app.session.get(id).unwrap().form[0].value, ["next"]);
    }

    /// Run a chain that asks to print, then opens an attached PDF: `here` as the web build runs it. While the Print
    /// dialog is open, the next script waits; once it has closed, it runs.
    fn waits_for_the_print_dialog(here: bool) {
        let ctx = egui::Context::default();
        let (mut app, id, identity) = app(&ctx);
        app.printer_source = Some(std::sync::Arc::new(Vec::new));
        let bytes = app.session.create_blank(100.0, 100.0, 1).unwrap().to_vec();
        let attach = pdfcraft_engine::Edit::AddAttachment { name: "other.pdf".into(), bytes, description: None, mime: None };
        app.session.apply(id, attach).unwrap();
        let scripts = chain(&["this.print();", "this.exportDataObject({cName: 'other.pdf', nLaunch: 2});"]);
        if here {
            app.run_mouse_up_scripts_here(&ctx, id, "t", identity, scripts);
        } else {
            app.run_mouse_up_scripts(&ctx, id, "t", identity, scripts, id);
        }
        let deadline = Instant::now() + Duration::from_secs(30);
        while !app.dialogs.is_open::<HostedPrint>() && Instant::now() < deadline {
            app.poll_script_dialog(&ctx);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(app.dialogs.is_open::<HostedPrint>(), "the first script opened the Print dialog");
        app.script_tick(&ctx);
        assert_eq!(app.active_ids().unwrap().1, id, "the dialog still shows the document that asked to print");
        assert!(app.script_pending.is_none(), "the next script waits");
        app.dialogs.cancel::<HostedPrint>(&ctx);
        while app.views.len() < 2 && Instant::now() < deadline {
            app.poll_script_dialog(&ctx);
            app.script_tick(&ctx);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(app.views.len(), 2, "the next script ran once the dialog had closed");
    }

    /// The Print dialog shows and prints the active document as it is until it closes, so the next script of the
    /// chain, which may open another or change this one, waits for it (#8685).
    #[test]
    fn a_chain_waits_for_the_print_dialog_it_opened() {
        waits_for_the_print_dialog(false);
    }

    #[test]
    fn a_chain_run_here_waits_for_the_print_dialog_it_opened() {
        waits_for_the_print_dialog(true);
    }

    /// Run a chain whose first script brings an attached PDF, open in a tab of its own, to the front: `here` as the web
    /// build runs it. A field of each document holds typing that isn't in its document yet.
    fn goes_on_behind_a_document_it_opened(here: bool) {
        let ctx = egui::Context::default();
        let (mut app, id, identity) = app(&ctx);
        let bytes = app.session.save_bytes(id).unwrap().to_vec();
        let attach = pdfcraft_engine::Edit::AddAttachment { name: "other.pdf".into(), bytes, description: None, mime: None };
        app.session.apply(id, attach).unwrap();
        let open = "this.exportDataObject({cName: 'other.pdf', nLaunch: 2});";
        app.run_mouse_up_scripts_here(&ctx, id, "t", identity, chain(&[open]));
        let type_in = |app: &mut PdfCraftApp, tab: usize, text: &str| {
            let field = app.session.get(app.views[tab].id).unwrap().form[0].clone();
            let draft = crate::forms_ui::Focus { text: text.into(), ..crate::forms_ui::open_focus(&field, 0) };
            app.views[tab].session.forms.focus = Some(draft);
        };
        type_in(&mut app, 1, "unfinished");
        app.active = Some(0);
        let scripts = chain(&[open, "getField('t').value += '!';"]);
        if here {
            type_in(&mut app, 0, "typed");
            app.run_mouse_up_scripts_here(&ctx, id, "t", identity, scripts);
        } else {
            app.run_mouse_up_scripts(&ctx, id, "t", identity, scripts, id);
            // Typed while the first script runs.
            type_in(&mut app, 0, "typed");
            let deadline = Instant::now() + Duration::from_secs(30);
            while app.script_pending.is_some() && Instant::now() < deadline {
                app.poll_script_dialog(&ctx);
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        let value = app.session.get(id).unwrap().form[0].value.concat();
        let typing = app.views[1].session.forms.focus.as_ref().map(|draft| draft.text.as_str());
        // The next script ran and read what was typed in its own document. The other one keeps its typing, in front.
        assert_eq!((value.as_str(), typing, app.active), ("typed!", Some("unfinished"), Some(1)));
    }

    /// A script of the chain may open another document: the next one still runs, for the document that was clicked, and
    /// leaves the one in front alone (#8685).
    #[test]
    fn a_chain_goes_on_behind_a_document_it_opened() {
        goes_on_behind_a_document_it_opened(false);
    }

    #[test]
    fn a_chain_run_here_goes_on_behind_a_document_it_opened() {
        goes_on_behind_a_document_it_opened(true);
    }
}
