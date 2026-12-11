//! Restore saved dismissals without reopening a notice in the current document.

use craft::ui::buttons::Button;
use craft::ui::contract::{Show as _, ShowContainer as _, clicked};
use craft::ui::display::Text;
use craft::ui::layout_components::Row;
use craft::ui::patterns::preferences::{PageSpec, RowKind, RowSpec};
use craft::ui::runtime::access::{Politeness, announce};
use egui::Ui;

use super::{Prefs, PrefsDraft};
use crate::PdfCraftApp;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Prompt {
    Secured,
    Form,
    Signature,
    All,
}

impl PrefsDraft {
    fn sync_prompts(&mut self, app: &PdfCraftApp) {
        self.show_secured_notice = app.show_secured_notice;
        self.show_form_field_reminder = app.show_form_field_reminder;
        self.ask_to_lock_signatures = app.ask_to_lock_signatures;
    }
}

impl PdfCraftApp {
    pub(crate) fn restore_hidden_prompt(&mut self, which: &str) -> Result<(), String> {
        let prompt = match which {
            "secured" => Prompt::Secured,
            "form" => Prompt::Form,
            "signature" => Prompt::Signature,
            "all" => Prompt::All,
            _ => return Err("restore-prompt must be secured, form, signature or all".into()),
        };
        self.restore_prompts(prompt);
        Ok(())
    }

    fn restore_prompts(&mut self, prompt: Prompt) {
        let secured = matches!(prompt, Prompt::Secured | Prompt::All) && !self.show_secured_notice;
        let form = matches!(prompt, Prompt::Form | Prompt::All) && !self.show_form_field_reminder;
        for view in &mut self.views {
            let Some(doc) = self.session.get(view.id) else { continue };
            view.defer_secured_notice |=
                secured && doc.security_summary().is_some_and(|s| !(s.owner || (s.permissions.modify() && s.permissions.assemble())));
            view.defer_form_reminder |= form && doc.info.fields.iter().any(|f| f.kind != pdfcraft_render::FieldKind::PushButton);
        }
        self.show_secured_notice |= secured;
        self.show_form_field_reminder |= form;
        self.ask_to_lock_signatures |= matches!(prompt, Prompt::Signature | Prompt::All);
        self.sync_open_prompt_preferences();
    }

    pub(crate) fn sync_open_prompt_preferences(&mut self) {
        if let Some(session) = self.preferences.as_mut() {
            session.draft.show_secured_notice = self.show_secured_notice;
            session.draft.show_form_field_reminder = self.show_form_field_reminder;
            session.draft.ask_to_lock_signatures = self.ask_to_lock_signatures;
        }
    }
}

impl Prefs<'_> {
    fn restore_from_preferences(&mut self, prompt: Prompt) {
        self.app.restore_prompts(prompt);
        self.draft.sync_prompts(self.app);
    }

    pub(super) fn restore_all_prompts(&mut self) {
        self.restore_from_preferences(Prompt::All);
    }

    pub(super) fn hidden_prompts_page(&self) -> PageSpec<'_> {
        PageSpec::new(
            "hidden_prompts",
            tl!("Hidden prompts"),
            vec![
                RowSpec::new("prompts.secured", tl!("Secured-document notice"), RowKind::Custom),
                RowSpec::new("prompts.form", tl!("Form field reminder"), RowKind::Custom),
                RowSpec::new("prompts.signature", tl!("Ask whether to lock a signature on save"), RowKind::Custom)
                    .help(tl!("Applies when Fill & Sign marks are kept editable on save.")),
                RowSpec::new("prompts.all", tl!("Restore all hidden prompts"), RowKind::CustomRows),
            ],
        )
    }

    pub(super) fn prompt_row(&mut self, ui: &mut Ui, key: &str) -> bool {
        let d = &*self.draft;
        let (shown, label, prompt) = match key {
            "prompts.secured" => (d.show_secured_notice, tl!("Restore secured-document notice"), Prompt::Secured),
            "prompts.form" => (d.show_form_field_reminder, tl!("Restore form field reminder"), Prompt::Form),
            "prompts.signature" => (d.ask_to_lock_signatures, tl!("Restore signature question"), Prompt::Signature),
            "prompts.all" => {
                (d.show_secured_notice && d.show_form_field_reminder && d.ask_to_lock_signatures, tl!("Restore all hidden prompts"), Prompt::All)
            }
            _ => return false,
        };
        let mut restore = false;
        Row::new().show(ui, |ui, _| {
            if prompt != Prompt::All {
                Text::new(if shown { tl!("Shown") } else { tl!("Hidden") }).show(ui);
            } else if shown {
                Text::new(tl!("No prompts are hidden.")).show(ui);
            }
            if !shown {
                restore = clicked(&Button::new(label).show(ui));
            }
        });
        if restore {
            self.restore_from_preferences(prompt);
            let message = if prompt == Prompt::All { tl!("All hidden prompts restored.") } else { tl!("Prompt restored.") };
            announce(ui.ctx(), message.to_string(), Politeness::Polite);
        }
        restore
    }
}
