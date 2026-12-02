use craft::behavior::IconId;
use craft::pages::ui::PageBody;
use craft::theme::variant::Tone;
use craft::ui::contract::Show as _;
use craft::ui::display::Badge;
use craft::ui::notices::{Notice as Bar, NoticeAction, NoticeIcon, NoticeLayout};
use craft::ui::runtime::env::Env;

use super::{DocView, Pos2, Rect, SnapshotKind};

/// Whether `p` lies in the bottom-left quadrant of `area`, where the page size shows (#1855).
pub(super) fn in_size_hint_zone(area: Rect, p: Pos2) -> bool {
    p.x >= area.min.x && p.x < area.center().x && p.y > area.center().y && p.y <= area.max.y
}

/// The current page's size, floating at the bottom-left of the document area while the pointer is
/// in that quadrant, as Acrobat does. Same formatter and unit as Document Properties. The pointer
/// counts only when it is over the body in the body's own layer, so a dialog or popup above hides the hint.
pub(super) fn page_size_hint(ui: &mut egui::Ui, body: &PageBody<'_>, page: &pdfcraft_render::PageInfo, units: crate::units::Unit) {
    let probe = ui.interact(body.rect, ui.scope_id().with("page-size-hint-zone"), egui::Sense::hover());
    let inside = probe.hover_pos().is_some_and(|p| in_size_hint_zone(body.rect, p));
    if !inside {
        return;
    }
    let text = units.size(f64::from(page.width), f64::from(page.height));
    // PLAN: a card notice is the framework's floating label with no interaction; its own surface padding is the inset.
    // Shrink-wrapped to its text, a little in from the corner, as production's pill sits.
    let font = egui::TextStyle::Body.resolve(ui.style());
    let wide = ui.painter().layout_no_wrap(text.to_string(), font, egui::Color32::WHITE).size().x + 40.0;
    let corner = egui::Rect::from_min_max(
        egui::pos2(body.rect.min.x + 10.0, body.rect.min.y),
        egui::pos2(body.rect.min.x + 10.0 + wide, body.rect.max.y - 10.0),
    );
    let builder = egui::UiBuilder::new().max_rect(corner).layout(egui::Layout::bottom_up(egui::Align::Min)).sense(egui::Sense::hover());
    ui.scope_builder(builder, |ui| {
        Bar::new(Tone::Neutral, text).layout(NoticeLayout::Card).icon(NoticeIcon::None).show(ui);
    });
}

/// Format `{current + 1} / {total}` with clamped, saturating arithmetic; `None` when the document has no pages.
pub(super) fn page_indicator_text(current: usize, total: usize) -> Option<String> {
    if total == 0 {
        return None;
    }
    let page = current.min(total.saturating_sub(1)).saturating_add(1);
    Some(format!("{page} / {total}"))
}

/// Persistent `current / total` page indicator pill at the bottom-center of the document area (#4810).
/// Display-only: never modifies the PDF or captures pointer events.
pub(super) fn page_indicator(ui: &mut egui::Ui, body: &PageBody<'_>, current: usize, total: usize) {
    let Some(text) = page_indicator_text(current, total) else {
        return;
    };
    if !body.rect.is_positive() {
        return;
    }
    let inset = Env::of(ui).tokens.space.pad.regular;
    let bottom = (body.rect.max.y - inset).max(body.rect.min.y);
    let band = Rect::from_min_max(egui::pos2(body.rect.min.x, body.rect.min.y), egui::pos2(body.rect.max.x, bottom));
    let builder = egui::UiBuilder::new()
        .id_salt("page-indicator")
        .max_rect(band)
        .layout(egui::Layout::bottom_up(egui::Align::Center))
        .sense(egui::Sense::empty());
    ui.scope_builder(builder, |ui| {
        Badge::new(text).show(ui);
    });
}

/// What the notice bar's buttons ask for.
pub(super) enum Notice {
    /// Reload the file that changed on disk, dropping unsaved changes.
    Reload,
    Security,
    Signatures,
    Repairs,
    /// Highlight fields was turned on or off.
    FieldHighlights(bool),
    /// Open the JavaScript console (the form's scripts were turned off; the error is there).
    Console,
    /// Unlock… (enter the permissions password).
    Unlock,
    /// Close this historical snapshot tab (View signed version / View revision).
    Close,
    /// Stop showing the secured-document notice, in every document (#4035).
    HideSecured,
    /// Dismiss only the ordinary AcroForm reminder across sessions.
    DismissFormReminder,
    /// Lock the placed signatures into the page (#2149).
    LockSignatures,
}

/// One page notice bar with the icon `icon`.
fn bar(_tone: Tone, icon: IconId, text: String) -> Bar<'static> {
    // Production paints every notice bar on the soft accent surface, whatever it warns of; the icon says which kind.
    Bar::new(Tone::Info, text).layout(NoticeLayout::Bar).icon(NoticeIcon::Custom(icon.into()))
}

/// What decides which notices [`notices`] shows, besides the document itself.
#[derive(Clone, Copy)]
pub(super) struct NoticeFlags {
    /// The form-field reminder is on in Preferences.
    pub show_form_field_reminder: bool,
    /// Opened without the owner password and something is restricted, and the notice is not turned off (#4035).
    pub secured: bool,
    /// The file was damaged and has been repaired.
    pub repaired: bool,
    /// Offer to lock a signature just placed into the page; false for a digitally signed document.
    pub lock_offer: bool,
}

/// The notices above the pages, one after another: a file changed on disk first, then what a historical
/// snapshot is, then pages cut at the renderer's limits, then the offer to lock a signature just
/// placed, then the signature status bar, a form's scripts having been turned off, security,
/// forms and warnings. None in full screen.
#[allow(clippy::cognitive_complexity)]
pub(super) fn notices(
    view: &mut DocView,
    doc: &pdfcraft_engine::Document,
    flags: NoticeFlags,
    signed: Option<(&'static str, Tone, &str, String)>,
    ui: &mut egui::Ui,
) -> Option<Notice> {
    let NoticeFlags { show_form_field_reminder, secured, repaired, lock_offer } = flags;
    // Full screen shows the page and nothing else (#1459), so the notice bar above the pages waits
    // until it is left; filling the screen, a bar would push the page past its bottom (#576).
    if view.presenting() {
        return None;
    }
    let info = &doc.info;
    let xfa = doc.xfa.as_ref();
    // The file changed on disk while this document has unsaved changes (#431): ask before
    // replacing it, ahead of every other notice.
    if view.disk_changed {
        let out = bar(
            Tone::Info,
            IconId::new("rotate_cw"),
            tl!("This file changed on disk. Reload shows the new version and drops your unsaved changes; Save replaces it with this version.")
                .to_string(),
        )
        .action(NoticeAction::new(tl!("Reload").to_string()).default_action())
        .dismiss()
        .show(ui);
        if out.dismissed {
            view.disk_changed = false;
        }
        return (out.action == Some(0)).then_some(Notice::Reload);
    }
    // A historical snapshot (View signed version / View revision): what it is, above the
    // signature and security bars, so the tab is never mistaken for the live document.
    if let Some(snap) = view.snapshot.as_ref() {
        let text = if snap.kind == SnapshotKind::SignedVersion {
            crate::i18n::fmt(
                tl!("You are viewing the signed version of “{from}” (revision {rev}). It is a snapshot: changes here won't affect the original."),
                &[("from", &snap.from), ("rev", &snap.revision.to_string())],
            )
        } else {
            crate::i18n::fmt(
                tl!("You are viewing revision {rev} of “{from}”. It is a snapshot: changes here won't affect the original."),
                &[("rev", &snap.revision.to_string()), ("from", &snap.from)],
            )
        };
        let out = bar(Tone::Info, IconId::new("clock"), text).action(NoticeAction::new(tl!("Close").to_string())).show(ui);
        if out.action == Some(0) {
            return Some(Notice::Close);
        }
    }
    // Content cut at the renderer's limits (#623): what is missing is not visible, so the page
    // is named in a bar of its own, which the signature, form and security bars below can't
    // replace and dismissing them doesn't hide. Dismissing it covers the pages cut so far: a
    // page found cut later shows it again.
    if view.cut_pages().iter().any(|p| !view.cut_notice_dismissed.contains(p)) {
        cut_pages_bar(view, ui);
    }
    // A page with any other render warning is named too (#4340), so a fallback colour or a
    // missing image isn't mistaken for the page's real appearance.
    if view.reports.warned_pages().iter().any(|(page, _)| !view.warn_notice_dismissed.contains(page)) {
        warned_pages_bar(view, ui);
    }
    // A signature just placed with Fill & Sign is a comment others can move (#2149): offer to
    // lock it into the page now. `lock_offer` is false for a digitally signed document.
    if lock_offer && !view.lock_offer_dismissed {
        let out = bar(Tone::Info, IconId::new("lock"), tl!("Signature added. Others can move it until it's locked.").to_string())
            .action(NoticeAction::new(tl!("Lock now").to_string()).default_action())
            .dismiss()
            .show(ui);
        if out.dismissed {
            view.lock_offer_dismissed = true;
        }
        if out.action == Some(0) {
            return Some(Notice::LockSignatures);
        }
    }
    if let Some((icon, tone, template, arg)) = signed {
        let out = bar(tone, IconId::new(icon), crate::i18n::fmt(tl!(template), &[("by", &arg)]))
            .action(NoticeAction::new(tl!("Signature panel").to_string()))
            .show(ui);
        return (out.action == Some(0)).then_some(Notice::Signatures);
    }
    // A form whose scripts were turned off no longer calculates or answers its buttons: that
    // comes before what else there is to say about the document.
    let scripts_off = doc.xfa_scripts_off();
    let fillable_form = info.fields.iter().any(|f| f.kind != pdfcraft_render::FieldKind::PushButton);
    let ordinary = show_form_field_reminder && fillable_form && !scripts_off && !secured && xfa.is_none() && info.xfa.is_none();
    if view.notice_dismissed && !ordinary {
        return None;
    }
    // What the document is as a form, if it is one: what the bar says first, secured or not.
    let form = if let Some(x) = xfa {
        let lang = crate::i18n::current();
        let pages = crate::i18n::trn(lang, x.pages as u64, "{n} page", "{n} pages");
        let fields = crate::i18n::trn(lang, x.fields as u64, "{n} field", "{n} fields");
        let mut text =
            crate::i18n::fmt(tl!("Dynamic XFA form laid out from its template: {pages}, {fields}."), &[("pages", &pages), ("fields", &fields)]);
        if !x.warnings.is_empty() {
            // The notes are clauses ("a picture is left out"); the first starts a sentence here.
            let notes = x.warnings.join("; ");
            let mut chars = notes.chars();
            text.push(' ');
            text.extend(chars.next().into_iter().flat_map(char::to_uppercase));
            text.push_str(chars.as_str());
            text.push('.');
        }
        Some((IconId::new("text-cursor-input"), Tone::Info, text, true))
    } else if info.xfa == Some(pdfcraft_render::Xfa::Dynamic) {
        Some((
            IconId::new("triangle-alert"),
            Tone::Warn,
            tl!("This is a dynamic XFA form, which PdfCraft can't display yet. What you see is the file's placeholder page.").to_string(),
            false,
        ))
    } else if info.xfa == Some(pdfcraft_render::Xfa::Static) {
        Some((
            IconId::new("text-cursor-input"),
            Tone::Info,
            tl!("XFA form: its fields and its XFA data are kept in step, so other viewers show what you fill in.").to_string(),
            true,
        ))
    } else if fillable_form && (show_form_field_reminder || secured) {
        // Push buttons alone (LaTeX `animate` frames, navigation buttons) leave nothing to fill in.
        Some((
            IconId::new("text-cursor-input"),
            Tone::Info,
            crate::i18n::fmt(tl!("This document contains {n} interactive form fields."), &[("n", &info.fields.len().to_string())]),
            true,
        ))
    } else {
        None
    };
    let msg = if scripts_off {
        Some((IconId::new("triangle-alert"), Tone::Info, crate::js_ui::scripts_off_notice(), true))
    } else if secured {
        // A secured form still says what it is, and keeps Highlight fields: the security
        // sentence follows the form's.
        let security = tl!("This document is secured. Some changes are restricted by its security settings.");
        Some(match form {
            Some((icon, tone, text, fields)) => (icon, tone, format!("{text} {security}"), fields),
            None => (IconId::new("lock"), Tone::Info, security.to_string(), false),
        })
    } else if form.is_some() {
        form
    } else if repaired {
        Some((
            IconId::new("bandage"),
            Tone::Info,
            tl!("This file was damaged and has been repaired. Saving keeps the repaired version.").to_string(),
            false,
        ))
    } else if !info.warnings.is_empty() {
        Some((IconId::new("triangle-alert"), Tone::Warn, info.warnings[0].clone(), false))
    } else {
        None
    };
    let (icon, tone, text, fields) = msg?;
    // What each action returns, by the action's index; `None` is the field highlight toggle.
    let mut results: Vec<Option<Notice>> = Vec::new();
    let mut notice = bar(tone, icon, text).dismiss();
    // Production lays the buttons out right to left, so the bar reads, left to right: Details, Don't show again,
    // Unlock, Security settings, JavaScript Console, then the field highlights next to the dismiss control.
    if repaired && !secured && info.fields.is_empty() {
        notice = notice.action(NoticeAction::new(tl!("Details").to_string()));
        results.push(Some(Notice::Repairs));
    }
    // Only when the bar shows the security message: a form's stopped scripts come first.
    if secured && !scripts_off {
        notice = notice.action(NoticeAction::new(tl!("Don't show again").to_string()));
        results.push(Some(Notice::HideSecured));
    }
    if secured && doc.can_unlock() {
        notice = notice.action(NoticeAction::new(tl!("Unlock…").to_string()).default_action());
        results.push(Some(Notice::Unlock));
    }
    if secured {
        notice = notice.action(NoticeAction::new(tl!("Security settings").to_string()));
        results.push(Some(Notice::Security));
    }
    if scripts_off {
        notice = notice.action(NoticeAction::new(tl!("JavaScript Console").to_string()));
        results.push(Some(Notice::Console));
    }
    if fields {
        let label = if view.session.highlight_fields { tl!("Hide field highlights") } else { tl!("Highlight fields") };
        notice = notice.action(NoticeAction::new(label.to_string()));
        results.push(None);
    }
    let out = notice.show(ui);
    if out.dismissed {
        if ordinary {
            return Some(Notice::DismissFormReminder);
        }
        view.notice_dismissed = true;
    }
    let taken = results.into_iter().nth(out.action?)?;
    Some(taken.unwrap_or_else(|| {
        view.session.highlight_fields = !view.session.highlight_fields;
        Notice::FieldHighlights(view.session.highlight_fields)
    }))
}

/// The notice naming the pages whose content was cut at the renderer's limits (#623).
fn cut_pages_bar(view: &mut DocView, ui: &mut egui::Ui) {
    let cut = view.cut_pages();
    let Some(&first) = cut.first() else { return };
    let page = first.saturating_add(1).to_string();
    let n = cut.len();
    let text = if n == 1 {
        crate::i18n::fmt(
            tl!("Page {page} holds more content than PdfCraft can read: part of it isn't drawn, and only part of its text can be found or copied."),
            &[("page", &page)],
        )
    } else {
        crate::i18n::fmt(
            tl!(
                "{n} pages hold more content than PdfCraft can read, page {page} first: parts of them aren't drawn, and only part of their text can be found or copied."
            ),
            &[("n", &n.to_string()), ("page", &page)],
        )
    };
    if bar(Tone::Warn, IconId::new("triangle-alert"), text).dismiss().show(ui).dismissed {
        view.cut_notice_dismissed.extend(cut);
    }
}

/// The bar naming pages with a render warning other than content truncation (#4340): a colour
/// painted in a fallback colour, a malformed indexed image, or a Type 3 font spaced by its own
/// procedures. Dismissing it covers the pages warned so far; a page warned later shows it again.
fn warned_pages_bar(view: &mut DocView, ui: &mut egui::Ui) {
    let warned = view.reports.warned_pages();
    let Some((first, kinds)) = warned.iter().find(|(page, _)| !view.warn_notice_dismissed.contains(page)) else { return };
    let page = first.saturating_add(1).to_string();
    let what = kinds
        .iter()
        .map(|kind| match kind {
            pdfcraft_render::RenderWarning::ColourFallback => {
                tl!("a colour couldn't be computed, so part of the page is painted in a fallback colour")
            }
            pdfcraft_render::RenderWarning::MalformedIndexedImage => {
                tl!("an image's colour table is malformed, so it may be drawn wrongly or not at all")
            }
            pdfcraft_render::RenderWarning::Type3WidthsMissing => {
                tl!("a Type 3 font has no widths, so its glyphs are spaced by their procedures")
            }
            // Content truncation has its own bar above, which also covers search and copy.
            pdfcraft_render::RenderWarning::ContentTruncated => tl!("part of the content isn't drawn"),
        })
        .collect::<Vec<_>>()
        .join("; ");
    let n = warned.len();
    let text = if n == 1 {
        crate::i18n::fmt(tl!("Page {page}: {what}."), &[("page", &page), ("what", &what)])
    } else {
        crate::i18n::fmt(
            tl!("{n} pages have render warnings, page {page} first: {what}."),
            &[("n", &n.to_string()), ("page", &page), ("what", &what)],
        )
    };
    if bar(Tone::Warn, IconId::new("triangle-alert"), text).dismiss().show(ui).dismissed {
        view.warn_notice_dismissed.extend(warned.iter().map(|(page, _)| *page));
    }
}

#[cfg(test)]
mod tests {
    use super::page_indicator_text;

    #[test]
    fn page_indicator_text_formats_clamps_and_hides_empty_documents() {
        assert_eq!(page_indicator_text(0, 0), None);
        assert_eq!(page_indicator_text(0, 1), Some("1 / 1".to_string()));
        assert_eq!(page_indicator_text(0, 42), Some("1 / 42".to_string()));
        assert_eq!(page_indicator_text(2, 42), Some("3 / 42".to_string()));
        assert_eq!(page_indicator_text(99, 3), Some("3 / 3".to_string()));
        assert_eq!(page_indicator_text(usize::MAX, 3), Some("3 / 3".to_string()));
    }
}
