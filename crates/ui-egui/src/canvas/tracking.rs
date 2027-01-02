//! Follow a word without changing the selection, clipboard or Find results.
use craft::text::find::FindMatch;
use craft::theme::variant::Tone;
use craft::ui::contract::{Politeness, Show as _};
use craft::ui::notices::{Notice, NoticeLayout};

use super::DocView;

pub(crate) struct Tracking {
    pub(super) word: Option<FindMatch>,
    pub(super) focus: bool,
    // Page to inspect next and direction. Keep the mark until another word is found.
    pending: Option<(usize, bool)>,
    label: String,
}

impl Tracking {
    pub(super) fn waiting_page(&self) -> Option<usize> {
        self.pending.map(|(page, _)| page)
    }
}

impl DocView {
    pub(crate) fn toggle_tracking(&mut self) {
        if self.tracking.take().is_none() {
            self.tracking = Some(Tracking { word: None, focus: true, pending: Some((self.current(), true)), label: String::new() });
        }
    }

    pub(super) fn tracking_bar(&self, ui: &mut egui::Ui) {
        let Some(t) = &self.tracking else { return };
        let label = if t.word.is_some() {
            crate::i18n::fmt(tl!("Reading {word} · Left and Right move by word · Esc stops tracking"), &[("word", &t.label)])
        } else if t.pending.is_some() {
            tl!("Looking for a word… Esc stops tracking").to_string()
        } else {
            tl!("No word found. Press Left to search earlier pages or Esc to stop tracking.").to_string()
        };
        Notice::new(Tone::Info, label).layout(NoticeLayout::Bar).announce(Politeness::Polite).show(ui);
    }

    /// Check only one page per pass. The normal text queue wakes us when a missing layer arrives.
    pub(super) fn follow_word(&mut self, ctx: &egui::Context, step: Option<bool>) {
        let Some(t) = &mut self.tracking else { return };
        if let Some(forward) = step {
            t.pending = Some((t.word.as_ref().map_or(self.view.current, |w| w.page), forward));
        }
        let Some((page, forward)) = t.pending else { return };
        let current = t.word.as_ref().filter(|w| w.page == page);
        let text = self.session.texts.get(&page);
        if text.is_none() && !self.session.text_failed.contains(&page) {
            if step.is_some() {
                ctx.request_repaint();
            }
            return;
        }
        let next = text.and_then(|text| {
            let glyphs = &text.glyphs;
            let readable = |i: &usize| !glyphs[*i].text.trim().is_empty();
            let index = if forward {
                (current.map_or(0, |w| w.range.end)..glyphs.len()).find(readable)
            } else {
                (0..current.map_or(glyphs.len(), |w| w.range.start)).rev().find(readable)
            }?;
            let (first, last) = text.word_at(index)?;
            let range = first..last + 1;
            // Keep very long runs of unspaced text out of the notice bar.
            let mut chars = glyphs[range.clone()].iter().flat_map(|g| g.text.chars());
            let mut label: String = chars.by_ref().take(80).collect();
            if chars.next().is_some() {
                label.push('…');
            }
            Some((FindMatch { page, range }, label))
        });
        ctx.request_repaint();
        let Some((word, label)) = next else {
            let next_page = if forward { (page + 1 < self.page_count).then_some(page + 1) } else { page.checked_sub(1) };
            t.pending = next_page.map(|page| (page, forward));
            return;
        };
        t.pending = None;
        t.label = label;
        t.word = Some(word.clone());
        // Keep the page still while the whole word is in view.
        let visible = |i| self.glyph_screen_rect(page, i).is_some_and(|r| self.viewport_rect().contains_rect(r));
        if !visible(word.range.start) || !visible(word.range.end - 1) {
            if let Some(at) = self.match_centre(&word).filter(|p| p.x.is_finite() && p.y.is_finite()) {
                self.view.go_to_point(page, at, (0.5, 0.5));
            } else {
                self.view.go_to(page);
            }
        }
    }
}
