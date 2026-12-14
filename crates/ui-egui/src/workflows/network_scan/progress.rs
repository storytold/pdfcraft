use crate::i18n::fmt;
use craft::theme::variant::Tone;
use craft::ui::contract::{Politeness, Props as _, Show as _};
use craft::ui::display::Progress;
use craft::ui::notices::{Notice, NoticeAction, NoticeLayout};
use pdfcraft_network_scan::ScanEvent;
use std::sync::{
    Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Default)]
struct Snapshot {
    phase: Option<ScanEvent>,
    images: u32,
}

pub(super) struct ScanProgress {
    pub(super) stop: AtomicBool,
    can_cancel: bool,
    initial: String,
    started: Instant,
    state: Mutex<Snapshot>,
    hidden: AtomicBool,
}

impl ScanProgress {
    pub(super) fn new(initial: String, can_cancel: bool) -> Self {
        Self { stop: AtomicBool::new(false), hidden: AtomicBool::new(false), state: Mutex::default(), initial, can_cancel, started: Instant::now() }
    }

    pub(super) fn record(&self, event: ScanEvent) {
        let mut state = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        match event {
            ScanEvent::ImagesScanned(n) => state.images = state.images.max(n),
            _ => state.phase = Some(event),
        }
    }

    pub(super) fn reveal(&self) {
        self.hidden.store(false, Ordering::Release);
    }

    pub(super) fn draw(&self, ui: &mut egui::Ui) {
        if self.hidden.load(Ordering::Acquire) {
            return;
        }
        let state = *self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let cancellable = self.can_cancel && state.phase != Some(ScanEvent::PreparingPdf);
        let stopping = cancellable && self.stop.load(Ordering::Acquire);
        let (label, fraction) = if stopping { (tl!("Cancelling scan…").to_string(), None) } else { self.describe(state) };
        let progress = fraction.map_or_else(Progress::indeterminate, Progress::new).label(label.clone());
        let mut card = Notice::new(Tone::Neutral, label)
            .title(crate::notices::title(crate::notices::ProgressKey::NetworkScan))
            .layout(NoticeLayout::Toast)
            .announce(Politeness::Polite)
            .dismiss()
            .content(progress, |_| {});
        if fraction.is_none() {
            let elapsed = self.started.elapsed().as_secs();
            let time = format!("{}:{:02}", elapsed / 60, elapsed % 60);
            card = card.lines([fmt(tl!("Elapsed {time}"), &[("time", &time)])]);
        }
        if cancellable && !stopping {
            card = card.action(NoticeAction::new(tl!("Cancel").to_string()));
        }
        let answer = card.show(ui);
        if answer.action.is_some() {
            self.stop.store(true, Ordering::Release);
        }
        if answer.dismissed {
            self.hidden.store(true, Ordering::Release);
        }
        ui.ctx().request_repaint_after(Duration::from_millis(100));
    }

    fn describe(&self, state: Snapshot) -> (String, Option<f32>) {
        let mut fraction = None;
        let label = match state.phase {
            None => self.initial.clone(),
            Some(ScanEvent::Scanning | ScanEvent::ImagesScanned(_)) => match state.images {
                0 => tl!("Scanning…").to_string(),
                1 => tl!("1 image scanned").to_string(),
                n => fmt(tl!("{count} images scanned"), &[("count", &n.to_string())]),
            },
            Some(ScanEvent::Receiving { transfer, bytes, length }) => {
                let amount = amount(bytes);
                let n = transfer.to_string();
                if let Some(total) = length.filter(|n| *n > 0) {
                    fraction = Some((bytes as f64 / total as f64).clamp(0.0, 1.0) as f32);
                    let rounded = (u128::from(bytes) * 100 + u128::from(total / 2)) / u128::from(total);
                    let percent = rounded.min(if bytes < total { 99 } else { 100 }).to_string();
                    fmt(tl!("Receiving transfer {n}, {percent}% ({amount})"), &[("n", &n), ("percent", &percent), ("amount", &amount)])
                } else {
                    fmt(tl!("Receiving transfer {n}, {amount} received"), &[("n", &n), ("amount", &amount)])
                }
            }
            Some(ScanEvent::Received(1)) => tl!("1 transfer received. Waiting for the scanner…").to_string(),
            Some(ScanEvent::Received(n)) => fmt(tl!("{count} transfers received. Waiting for the scanner…"), &[("count", &n.to_string())]),
            Some(ScanEvent::WindowsTransfer { files, bytes }) => {
                let amount = amount(bytes);
                match (files, bytes) {
                    (0, _) => fmt(tl!("Receiving scan from Windows, {amount} written"), &[("amount", &amount)]),
                    (1, 0) => tl!("Windows transferred 1 file").to_string(),
                    (1, _) => fmt(tl!("Windows transferred 1 file, {amount} written"), &[("amount", &amount)]),
                    (n, 0) => fmt(tl!("Windows transferred {count} files"), &[("count", &n.to_string())]),
                    (n, _) => fmt(tl!("Windows transferred {count} files, {amount} written"), &[("count", &n.to_string()), ("amount", &amount)]),
                }
            }
            #[cfg(target_os = "linux")]
            Some(ScanEvent::SanePage { page, percent }) => {
                let page = page.to_string();
                if let Some(percent) = percent {
                    fraction = Some(f32::from(percent) / 100.0);
                    fmt(tl!("Scanning page {page}, {percent}%"), &[("page", &page), ("percent", &percent.to_string())])
                } else {
                    fmt(tl!("Scanning page {page}…"), &[("page", &page)])
                }
            }
            Some(ScanEvent::PreparingPdf) => tl!("Creating the PDF…").to_string(),
        };
        (label, fraction)
    }
}

fn amount(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{} KiB", bytes / 1024)
    } else {
        format!("{:.1} MiB", bytes as f64 / 1048576.0)
    }
}
