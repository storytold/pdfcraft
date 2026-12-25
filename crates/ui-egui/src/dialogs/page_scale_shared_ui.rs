//! Scale pages, second step: asked only when a measuring scale the scaled pages use is also used by
//! pages left as they are. The scaled pages get a scale of their own, or one already in the
//! document that matches (`ScaleRequest::shared`).

use craft::ui::contract::{Bind, Show as _};
use craft::ui::dialog::dialog_id;
use craft::ui::display::Text;
use craft::ui::patterns::form_dialogs::{DialogFields, HostedParamDialog, Param, ParamDialog, ParamKind};
use pdfcraft_cos::ObjRef;
use pdfcraft_engine::{DocId, ScaleRequest, SharedMeasures, SharedScale};

use crate::PdfCraftApp;
use crate::i18n;

const KEY: &str = "page.scale.shared";
const OWN: &str = "own";
const EXISTING: &str = "existing";

/// A scaling waiting on the answer.
pub(crate) struct Pending {
    pub doc: DocId,
    /// The document's edit generation when asked: an edit or Undo since makes `pages` stale.
    pub generation: u64,
    pub pages: Vec<usize>,
    pub request: ScaleRequest,
    pub shared: Vec<SharedScale>,
}

/// "page 2" or "pages 2, 5" for 0-based `pages`, the first of `total`; "pages 2, 5 and 3 more"
/// when the list is short of it.
fn page_list(pages: &[usize], total: usize) -> String {
    let list = pages.iter().map(|p| (p + 1).to_string()).collect::<Vec<_>>().join(", ");
    let words = if total == 1 { tl!("page {list}") } else { tl!("pages {list}") };
    let named = i18n::fmt(words, &[("list", &list)]);
    match total.checked_sub(pages.len()).filter(|more| *more > 0) {
        Some(more) => i18n::fmt(tl!("{pages} and {n} more"), &[("pages", &named), ("n", &more.to_string())]),
        None => named,
    }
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
    } else if shared.iter().any(|s| !s.matches_complete) {
        tl!("No matching scale was found among the ones compared; the document has too many scales to compare them all.")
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
                    i18n::fmt(
                        tl!("{scale} ({pages})"),
                        &[("scale", &scale_name(m.ratio.as_deref(), m.measure)), ("pages", &page_list(&m.pages, m.page_count))],
                    )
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

/// Why the question is asked, naming the shared scales and the pages that keep them. When some
/// scale has a match, it also says which have none (they get their own scale either way) and
/// that a match reads to within rounding.
fn explanation(shared: &[SharedScale]) -> String {
    let mut lines: Vec<String> = shared
        .iter()
        .map(|s| {
            i18n::fmt(
                tl!("{scale} is also used on {kept}, which keeps it as it is."),
                &[("scale", &scale_name(s.ratio.as_deref(), s.measure)), ("kept", &page_list(&s.kept_pages, s.kept_count))],
            )
        })
        .collect();
    match no_match(shared) {
        Some(why) => lines.push(why.to_string()),
        None => {
            for s in shared.iter().filter(|s| s.matches.is_empty() && s.matches_complete) {
                let name = scale_name(s.ratio.as_deref(), s.measure);
                lines.push(if s.scale.is_none() {
                    i18n::fmt(tl!("The pages that use {scale} are scaled by different amounts, so no one scale matches them all and they get their own scale."), &[("scale", &name)])
                } else {
                    i18n::fmt(tl!("No other scale reads as {scale} would, so its pages get their own scale either way."), &[("scale", &name)])
                });
            }
            if shared.iter().any(|s| !s.matches_complete) {
                lines.push(
                    tl!(
                        "More scales may match than are listed: the list is limited, and the search stops early in a document with very many scales."
                    )
                    .to_string(),
                );
            }
            lines.push(
                tl!("A matching scale reads the same except where a value falls on a rounding step, which can show one step apart.").to_string(),
            );
        }
    }
    lines.join("\n")
}

impl PdfCraftApp {
    /// Asks what the scaled pages use for the shared scales in `pending`. While the question is
    /// already open, or answered but not yet acted on (a second Scale pages from an agent), the
    /// first is kept and this one refused ([`Self::page_scale_shared_waits`]).
    pub(crate) fn open_page_scale_shared(&mut self, ctx: &egui::Context, pending: Pending) {
        if self.page_scale_shared_waits() {
            return;
        }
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

    /// Whether a shared-scale question is open, or answered but not yet acted on; if so, says
    /// that another Scale pages scales nothing until it is answered.
    pub(crate) fn page_scale_shared_waits(&mut self) -> bool {
        let waits = self.page_scale_shared.is_some() || self.dialogs.stack().contains(dialog_id(KEY));
        if waits {
            self.notify_tr("Scale pages is already asking about a shared measuring scale, so nothing was scaled. Answer it first.");
        }
        waits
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
        if self.session.get(pending.doc).map(|d| d.edit_generation()) != Some(pending.generation) {
            self.notify_tr("The document changed while Scale pages was open, so nothing was scaled. Open Scale pages again.");
            return;
        }
        let request = ScaleRequest { shared: choice_of(&result.fields, &pending.shared), ..pending.request };
        self.scale_pages_and_tell(ctx, pending.doc, pending.pages, request);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pdfcraft_engine::ScaleMatch;

    fn shared(matches: usize, matches_complete: bool) -> SharedScale {
        let found = ScaleMatch { measure: ObjRef::new(7, 0), ratio: None, pages: vec![2], page_count: 1 };
        SharedScale {
            measure: ObjRef::new(6, 0),
            ratio: None,
            scaled_pages: vec![0],
            kept_pages: vec![1],
            kept_count: 1,
            scale: Some(2.0),
            matches: vec![found; matches],
            matches_complete,
        }
    }

    #[test]
    fn a_search_cut_short_is_said_even_with_matches_listed() {
        let more = "More scales may match than are listed";
        assert!(explanation(&[shared(32, false)]).contains(more));
        assert!(!explanation(&[shared(1, true)]).contains(more));
        assert!(params(&[shared(32, false)]).len() == 2, "the listed matches stay offered");
    }

    #[test]
    fn a_scale_with_no_one_amount_says_so_beside_one_that_has_a_match() {
        let mut mixed = shared(0, true);
        mixed.scale = None;
        let said = explanation(&[shared(1, true), mixed]);
        assert!(said.contains("scaled by different amounts"), "{said}");
        assert!(!said.contains("No other scale reads as"), "{said}");
    }
}
