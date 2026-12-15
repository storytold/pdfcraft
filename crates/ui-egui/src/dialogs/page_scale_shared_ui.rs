//! Scale pages, second step: asked only when a measuring scale the scaled pages use is also used by
//! pages left as they are. The scaled pages get a scale of their own, or one already in the
//! document that matches (`ScaleRequest::shared`).

use craft::ui::contract::{Bind, Show as _};
use craft::ui::dialog::dialog_id;
use craft::ui::display::Text;
use craft::ui::patterns::form_dialogs::{DialogFields, HostedParamDialog, Param, ParamDialog, ParamKind};
use pdfcraft_cos::ObjRef;
use pdfcraft_engine::{DocId, Edit, ScaleRequest, SharedMeasures, SharedScale};

use crate::PdfCraftApp;
use crate::i18n;

const KEY: &str = "page.scale.shared";
const OWN: &str = "own";
const EXISTING: &str = "existing";

/// A scaling waiting on the answer.
pub(crate) struct Pending {
    pub doc: DocId,
    pub pages: Vec<usize>,
    pub request: ScaleRequest,
    pub shared: Vec<SharedScale>,
}

/// "page 2" or "pages 2, 5" for 0-based `pages`.
fn page_list(pages: &[usize]) -> String {
    let list = pages.iter().map(|p| (p + 1).to_string()).collect::<Vec<_>>().join(", ");
    let words = if pages.len() == 1 { tl!("page {list}") } else { tl!("pages {list}") };
    i18n::fmt(words, &[("list", &list)])
}

/// A scale as the user knows it: its ratio, else its object number.
fn scale_name(ratio: Option<&str>, measure: ObjRef) -> String {
    match ratio {
        Some(r) => r.to_string(),
        None => i18n::fmt(tl!("unnamed scale (object {n})"), &[("n", &measure.num.to_string())]),
    }
}

fn match_key(i: usize) -> String {
    format!("match{i}")
}

fn match_id(m: ObjRef) -> String {
    format!("{} {}", m.num, m.generation)
}

/// Why no existing scale can be used, when none can.
fn no_match(shared: &[SharedScale]) -> Option<&'static str> {
    if !shared.iter().all(|s| s.matches.is_empty()) {
        return None;
    }
    Some(if shared.iter().any(|s| s.scale.is_none()) {
        tl!("The pages are scaled by different amounts, so no one scale matches them all.")
    } else {
        tl!("No other scale in the document reads the same as the rescaled one.")
    })
}

/// The rows: the choice, and under its second option a list of matches per shared scale.
fn params(shared: &[SharedScale]) -> Vec<Param> {
    let options = vec![
        (OWN.to_string(), tl!("Give these pages their own scale").into()),
        (EXISTING.to_string(), tl!("Use an existing scale that matches").into()),
    ];
    let mut choice = Param::new("use", tl!("Scaled pages use"), ParamKind::radio(options, Some(OWN.to_string()))).stacked_options();
    if let Some(why) = no_match(shared) {
        choice = choice.disabled_option(EXISTING, why);
    }
    let mut rows = vec![choice];
    for (i, s) in shared.iter().enumerate().filter(|(_, s)| !s.matches.is_empty()) {
        let entries = s
            .matches
            .iter()
            .map(|m| {
                (
                    match_id(m.measure),
                    i18n::fmt(tl!("{scale} ({pages})"), &[("scale", &scale_name(m.ratio.as_deref(), m.measure)), ("pages", &page_list(&m.pages))])
                        .into(),
                )
            })
            .collect();
        let label = i18n::fmt(tl!("Instead of {scale}"), &[("scale", &scale_name(s.ratio.as_deref(), s.measure))]);
        let first = s.matches.first().map(|m| match_id(m.measure));
        rows.push(Param::new(match_key(i), label, ParamKind::choice(entries, first)).enabled_when("use", EXISTING).under_option(EXISTING));
    }
    rows
}

/// What the scaled pages use, as the answer says.
fn choice_of(fields: &DialogFields, shared: &[SharedScale]) -> SharedMeasures {
    if fields.text("use") != Some(EXISTING) {
        return SharedMeasures::Split;
    }
    let pairs = shared
        .iter()
        .enumerate()
        .filter_map(|(i, s)| {
            let picked = fields.text(&match_key(i))?;
            s.matches.iter().find(|m| match_id(m.measure) == picked).map(|m| (s.measure, m.measure))
        })
        .collect();
    SharedMeasures::Reuse(pairs)
}

/// Why the question is asked, naming the shared scales and the pages that keep them.
fn explanation(shared: &[SharedScale]) -> String {
    let lines: Vec<String> = shared
        .iter()
        .map(|s| {
            i18n::fmt(
                tl!("{scale} is also used on {kept}, which keeps it as it is."),
                &[("scale", &scale_name(s.ratio.as_deref(), s.measure)), ("kept", &page_list(&s.kept_pages))],
            )
        })
        .collect();
    let mut text = lines.join("\n");
    if let Some(why) = no_match(shared) {
        text = format!("{text}\n{why}");
    }
    text
}

impl PdfCraftApp {
    /// Asks what the scaled pages use for the shared scales in `pending`.
    pub(crate) fn open_page_scale_shared(&mut self, ctx: &egui::Context, pending: Pending) {
        let shared = pending.shared.clone();
        let dialog = HostedParamDialog::new(ctx, KEY, DialogFields::new(), move |fields| {
            let why = explanation(&shared);
            ParamDialog::new(KEY, tl!("Shared Measuring Scale"), params(&shared))
                .values(Bind::bound(fields))
                .ok_label(tl!("Scale").into())
                .shaped(|dialog| dialog.resizable(true))
                .below(move |ui, _| {
                    Text::new(why.clone()).show(ui);
                })
        });
        self.page_scale_shared = Some(pending);
        crate::dialogs::host::open(self, dialog);
    }

    /// Scales the pages once the shared-scale question was answered with OK; Cancel scales nothing.
    pub(crate) fn page_scale_shared_pass(&mut self, ctx: &egui::Context) {
        let Some(answer) = self.dialogs.take_by_id::<HostedParamDialog>(dialog_id(KEY)) else { return };
        let Some(pending) = self.page_scale_shared.take() else { return };
        let Some(result) = answer.ok() else { return };
        if self.active_ids().is_none_or(|(_, id)| id != pending.doc) {
            self.notify_tr("Another document came to the front while Scale pages was open, so nothing was scaled. Open Scale pages again.");
            return;
        }
        let request = ScaleRequest { shared: choice_of(&result.fields, &pending.shared), ..pending.request };
        self.apply_edit(ctx, Edit::ScalePages { pages: pending.pages, request });
    }
}
