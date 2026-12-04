//! Show only a measured printable area for the stock the job will feed.

use pdfcraft_engine::print::Sheet;

/// A stock's feed dimensions and unprintable margins in points, ordered left, bottom, right, top.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Imageable {
    size: (f64, f64),
    margins: [f64; 4],
}

impl Imageable {
    /// Bounds in the laid-out sheet's bottom-left coordinates. A mixed-orientation job may be
    /// turned by the spooler, so the caller only permits a turn for a wholly landscape job.
    pub(super) fn bounds(self, (width, height): (f64, f64), landscape: bool) -> Option<[f64; 4]> {
        let same = |w: f64, h: f64| (self.size.0 - w).abs() <= 0.5 && (self.size.1 - h).abs() <= 0.5;
        let [left, bottom, right, top] = self.margins;
        // Landscape images turn counter-clockwise onto the physical media. Map its margins
        // back into the image coordinates (IPP orientation-requested 4, Print Schema Landscape).
        let [left, bottom, right, top] = if landscape && self.size.0 < self.size.1 && same(height, width) {
            [bottom, right, top, left]
        } else if same(width, height) {
            [left, bottom, right, top]
        } else {
            return None;
        };
        let margins = [left, bottom, right, top];
        (margins.iter().all(|m| m.is_finite() && *m >= 0.0) && margins.iter().any(|m| *m > 0.0) && left + right < width && bottom + top < height)
            .then_some([left, bottom, width - right, height - top])
    }

    /// The laid-out page rectangle intersects an unprintable strip of this sheet. Placement
    /// already has the selected scale, rotation, and any source clipping applied.
    pub(super) fn clips(self, sheet: &Sheet, landscape: bool) -> bool {
        let Some([left, bottom, right, top]) = self.bounds(sheet.size, landscape) else { return false };
        // Sub-point differences can come from rounding the media size in the driver's catalog.
        const EPS: f64 = 0.1;
        sheet.placed.iter().any(|page| {
            let [x0, y0, x1, y1] = page.matrix.bbox(page.clip);
            // Only page area still on the imposed PDF sheet can be clipped by the printer.
            let (x0, y0) = (x0.max(0.0), y0.max(0.0));
            let (x1, y1) = (x1.min(sheet.size.0), y1.min(sheet.size.1));
            x0 < x1 && y0 < y1 && (x0 < left - EPS || y0 < bottom - EPS || x1 > right + EPS || y1 > top + EPS)
        })
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use std::sync::Arc;

    use craft::host::queue::{JobQueue, Priority, QueueOptions};
    use craft::host::{Jobs, Wake};
    use pdfcraft_engine::print::{SizeMode, spool};

    use super::Imageable;
    use crate::workflows::print_ui::{Handling, PrintDraft};

    #[derive(Clone, Debug, PartialEq)]
    struct Stock {
        destination: String,
        media: String,
        size: (f64, f64),
        named: Option<NamedForm>,
    }

    #[derive(Clone, Debug, PartialEq)]
    struct NamedForm {
        form: spool::WindowsPaperForm,
        driver_settings_revision: u64,
        duplex: Option<spool::Duplex>,
        grayscale: bool,
        as_image: bool,
        copies: u32,
        collate: bool,
    }

    impl Stock {
        fn selected(draft: &PrintDraft, oriented_sheet: Option<(f64, f64)>) -> Option<Self> {
            if draft.handling != Handling::Size || draft.paper_is_custom() {
                return None;
            }
            match draft.size {
                SizeMode::Actual => {}
                SizeMode::Custom(_) if (draft.custom_scale - 100.0).abs() < 0.0001 => {}
                _ => return None,
            }
            let destination = draft.printer.as_ref()?;
            if draft.papers_loading.as_ref() == Some(destination)
                || draft.pending_setup_form.is_some()
                || draft.driver_settings_error.is_some()
                || destination == crate::web_print::BROWSER_PRINTER
            {
                return None;
            }
            if draft.driver_choices.keys().any(|name| name.eq_ignore_ascii_case("orientation-requested")) {
                return None;
            }
            let name = draft.paper_name();
            #[cfg(unix)]
            let media = draft.media_key(&name)?.to_owned();
            #[cfg(not(unix))]
            let media = name;
            let named = draft.windows_form().map(|form| NamedForm {
                form: form.clone(),
                driver_settings_revision: draft.driver_settings_revision,
                duplex: draft.chosen_duplex(),
                grayscale: draft.grayscale,
                as_image: draft.as_image,
                copies: draft.copies,
                collate: draft.collate,
            });
            let size = if named.is_some() { oriented_sheet? } else { draft.paper_size() };
            Some(Self { destination: destination.clone(), media, size, named })
        }
    }

    /// One in-flight read and only the selected destination and stock's result. The host wakes
    /// the dialog when the lookup finishes. Switching stock discards any obsolete reply.
    pub(in crate::workflows::print_ui) struct Read {
        jobs: JobQueue<(), Option<Imageable>>,
        stock: Option<Stock>,
        measured: Option<Imageable>,
    }

    impl Read {
        pub(in crate::workflows::print_ui) fn new(jobs: Arc<dyn Jobs>, wake: Wake) -> Self {
            Self {
                jobs: JobQueue::new(jobs, wake, QueueOptions { lanes: 1, name: "print-imageable", ..Default::default() }),
                stock: None,
                measured: None,
            }
        }

        pub(in crate::workflows::print_ui) fn clear(&mut self) {
            self.jobs.reprioritize(|_, _| None);
            while self.jobs.try_recv().is_some() {}
            self.stock = None;
            self.measured = None;
        }

        pub(in crate::workflows::print_ui) fn for_draft(&mut self, draft: &PrintDraft, oriented_sheet: Option<(f64, f64)>) -> Option<Imageable> {
            let requested = Stock::selected(draft, oriented_sheet);
            // Copy the potentially large private settings only when starting a new measurement.
            let job = (requested != self.stock && requested.as_ref().is_some_and(|stock| stock.named.is_some())).then(|| draft.job(""));
            self.select(requested, move |selected| {
                let Stock { destination, media, size, named } = selected;
                pdfcraft_engine::guard(|| match named {
                    Some(NamedForm { form, .. }) => spool::windows_form_margins(&form, job.as_ref()?, size),
                    None => spool::printer_margins(&destination, &media, size),
                })
                .ok()
                .flatten()
                .map(|margins| Imageable { size, margins })
            })
        }

        fn select(&mut self, wanted: Option<Stock>, read: impl FnOnce(Stock) -> Option<Imageable> + Send + 'static) -> Option<Imageable> {
            if wanted != self.stock {
                self.clear();
                self.stock = wanted.clone();
                if let Some(selected) = wanted {
                    self.jobs.submit((), Priority::VISIBLE, move |_| read(selected));
                }
            }
            if let Some(done) = self.jobs.try_recv() {
                self.measured = done.result;
            }
            self.measured
        }
    }

    #[cfg(test)]
    mod tests {
        use super::{Imageable, Read, Stock};
        use crate::workflows::print_ui::PrintDraft;
        use craft::host::{ManualJobs, Wake};
        use pdfcraft_engine::print::SizeMode;
        use std::sync::Arc;

        #[test]
        fn selected_stock_can_use_actual_or_custom_one_hundred_percent() {
            let mut draft = PrintDraft { printer: Some("Office".into()), size: SizeMode::Actual, ..Default::default() };
            draft.paper_keys = Some(("Office".into(), [("US Letter".into(), "Letter.FullBleed".into())].into()));
            let actual = Stock::selected(&draft, None).unwrap();
            #[cfg(unix)]
            assert_eq!(actual.media, "Letter.FullBleed");
            draft.size = SizeMode::Custom(100.0);
            assert_eq!(Stock::selected(&draft, None), Some(actual));
            draft.custom_scale = 103.0;
            assert!(Stock::selected(&draft, None).is_none());
            draft.size = SizeMode::Fit;
            assert!(Stock::selected(&draft, None).is_none());
            draft.size = SizeMode::Actual;
            draft.papers_loading = draft.printer.clone();
            assert!(Stock::selected(&draft, None).is_none());
            draft.printer = None;
            assert!(Stock::selected(&draft, None).is_none());
        }

        #[test]
        fn a_reply_for_another_same_size_stock_cannot_change_the_preview() {
            let jobs = Arc::new(ManualJobs::new());
            let mut reads = Read::new(jobs.clone(), Wake::none());
            let size = (612.0, 792.0);
            let stock = |media: &str| Stock { destination: "Office".into(), media: media.into(), size, named: None };
            let plain = Imageable { size, margins: [5.0, 10.0, 15.0, 20.0] };
            assert!(reads.select(Some(stock("Letter")), move |_| Some(plain)).is_none());
            jobs.run_all();
            let full_bleed = Imageable { size, margins: [0.0; 4] };
            assert!(reads.select(Some(stock("Letter.FullBleed")), move |_| Some(full_bleed)).is_none());
            jobs.run_all();
            assert_eq!(reads.select(Some(stock("Letter.FullBleed")), |_| None), Some(full_bleed));
            assert!(reads.select(None, |_| None).is_none());
        }

        #[cfg(windows)]
        #[test]
        fn a_windows_form_keeps_its_identity_and_properties_across_preview_and_preset() {
            let Ok(queue) = std::env::var("PDFCRAFT_TEST_WINDOWS_FORM_QUEUE") else { return };
            assert!(queue.starts_with("PdfCraft form QA "));
            let catalog = super::spool::printer_paper_catalog(&queue);
            let named: Vec<_> =
                catalog.papers.iter().filter_map(|(name, size)| catalog.windows_forms.get(name).map(|form| (name, size, form))).collect();
            let ((left, size, first), (right, _, second)) = named
                .iter()
                .enumerate()
                .find_map(|(index, a)| named[index + 1..].iter().find(|b| a.1 == b.1 && a.2.id() != b.2.id()).map(|b| (a, b)))
                .expect("the private driver advertises distinct equal-size forms");
            let mut automatic = PrintDraft { printer: Some(queue.clone()), ..Default::default() };
            let mut ambiguous = catalog.clone();
            ambiguous.default_windows_form = None;
            automatic.apply_paper_catalog(&queue, ambiguous);
            automatic.apply_default_paper(Some((left.to_string(), **size)));
            assert!(automatic.windows_form().is_none(), "geometry alone cannot promote the first matching form to an explicit choice");
            let mut confirmed = catalog.clone();
            confirmed.default_windows_form = Some(second.id());
            automatic.apply_paper_catalog(&queue, confirmed);
            automatic.apply_default_paper(Some((right.to_string(), **size)));
            assert_eq!(automatic.windows_form().unwrap().id(), second.id(), "the confirmed second form is the default");
            let mut draft = PrintDraft { printer: Some(queue.clone()), size: SizeMode::Actual, ..Default::default() };
            draft.apply_paper_catalog(&queue, catalog.clone());
            draft.paper = draft.paper_index(left).unwrap();
            draft.paper_overridden = true;
            draft.windows_form_picked = true;
            let left_stock = Stock::selected(&draft, Some(**size)).unwrap();
            assert_eq!(left_stock.named.unwrap().form.id(), first.id());
            draft.paper = draft.paper_index(right).unwrap();
            assert_eq!(draft.windows_form().unwrap().id(), second.id());
            let before = Stock::selected(&draft, Some(**size)).unwrap();
            let mut bytes = vec![0x5a; 228];
            bytes[68..70].copy_from_slice(&220u16.to_le_bytes());
            bytes[70..72].copy_from_slice(&8u16.to_le_bytes());
            let settings = super::spool::DriverSettings::new(&queue, super::spool::rgb::DevMode::from_bytes(bytes).unwrap());
            draft
                .driver_dialog_with(|job| {
                    job.driver_settings = Some(settings.clone());
                    Ok(true)
                })
                .unwrap();
            let after = Stock::selected(&draft, Some(**size)).unwrap();
            assert_ne!(before, after, "Properties changes invalidate the measured result");
            assert_eq!(draft.job("").driver_settings.as_ref(), Some(&settings));
            draft.remember_setup();
            let mut reopened = PrintDraft { printer: Some(queue.clone()), setups: draft.setups, ..Default::default() };
            reopened.apply_setup();
            assert!(reopened.settings(1, &[]).is_err(), "a saved Windows form waits for the current queue");
            reopened.apply_paper_catalog(&queue, catalog.clone());
            reopened.resolve_setup_paper();
            assert_eq!(reopened.windows_form().unwrap().id(), second.id());
            assert!(reopened.job("fixture").driver_settings.is_none(), "private settings are job-only");
            let mut refreshed = catalog.clone();
            refreshed.windows_forms.retain(|_, form| form.id() != second.id());
            refreshed.papers.retain(|(label, _)| label != *right);
            reopened.apply_paper_catalog(&queue, refreshed);
            assert!(reopened.settings(1, &[]).is_err(), "an equal-size neighbour cannot replace a missing form");
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) use native::Read;

#[cfg(test)]
mod tests;
