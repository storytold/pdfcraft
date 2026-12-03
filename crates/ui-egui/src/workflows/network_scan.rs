use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

use craft::host::queue::Priority;
use craft::ui::contract::Bind;
use craft::ui::dialog::dialog_id;
use craft::ui::patterns::form_dialogs::{DialogFields, HostedParamDialog, Param, ParamDialog, ParamKind};
use pdfcraft_network_scan::{Capabilities, Colour, Paper, Scanner, Settings, Source};

use crate::notices::{self, ProgressKey, ProgressNotice};
use crate::{PdfCraftApp, Queue};

const ADDRESS: &str = "create.scanner.address";
const OPTIONS: &str = "create.scanner.settings";

pub(crate) enum Outcome {
    Connected(String, Scanner, Capabilities),
    Scanned(Arc<Vec<u8>>, Option<String>),
}

#[derive(Default)]
pub(crate) struct ScanState {
    connected: Option<(Scanner, Capabilities)>,
    active: Option<Arc<ScanProgress>>,
    last_count: usize,
}

#[derive(Default)]
struct ScanProgress {
    stop: AtomicBool,
    received: AtomicUsize,
}

pub(crate) type ScanQueue = Queue<(), Result<Outcome, String>>;

fn source_name(s: Source) -> (&'static str, String) {
    match s {
        Source::Glass => ("glass", tl!("Flatbed").to_string()),
        Source::Feeder => ("feeder", tl!("Feeder, one side").to_string()),
        Source::Duplex => ("duplex", tl!("Feeder, both sides").to_string()),
    }
}

fn colour_name(c: Colour) -> (&'static str, String) {
    match c {
        Colour::Colour => ("colour", tl!("Colour").to_string()),
        Colour::Gray => ("gray", tl!("Grayscale").to_string()),
        Colour::Mono => ("mono", tl!("Black and white").to_string()),
    }
}

fn paper_name(p: Paper) -> (&'static str, String) {
    match p {
        Paper::Letter => ("letter", tl!("US Letter").to_string()),
        Paper::A4 => ("a4", "A4".into()),
        Paper::Legal => ("legal", tl!("US Legal").to_string()),
        Paper::Full => ("full", tl!("Full scan area").to_string()),
    }
}

fn choice<T: Copy>(fields: &mut DialogFields, key: &str, title: &str, values: &[T], default: T, label: impl Fn(T) -> (String, String)) -> (T, Param) {
    let previous = fields.text(key).unwrap_or_default();
    let default_id = label(default).0;
    let selected = values
        .iter()
        .find(|v| label(**v).0 == previous)
        .or_else(|| values.iter().find(|v| label(**v).0 == default_id))
        .or(values.first())
        .copied()
        .unwrap_or(default);
    let id = label(selected).0;
    fields.set(key, id.clone());
    let options = values
        .iter()
        .map(|v| {
            let (k, v) = label(*v);
            (k, v.into())
        })
        .collect();
    (selected, Param::new(key, title.to_string(), ParamKind::choice(options, Some(id))))
}

fn settings_form(fields: &mut DialogFields, caps: &Capabilities) -> (Settings, Vec<Param>) {
    let (source, s) = choice(fields, "source", tl!("Source"), &caps.sources(), Source::Glass, |v| {
        let (id, name) = source_name(v);
        (id.into(), name)
    });
    let (colour, c) = choice(fields, "colour", tl!("Colour mode"), &caps.colours(source), Colour::Colour, |v| {
        let (id, name) = colour_name(v);
        (id.into(), name)
    });
    let (dpi, d) = choice(fields, "dpi", tl!("Resolution (dpi)"), &caps.resolutions(source, colour), 300, |v| (v.to_string(), v.to_string()));
    let (paper, p) = choice(fields, "paper", tl!("Paper size"), &caps.papers(source, colour, dpi), Paper::Letter, |v| {
        let (id, name) = paper_name(v);
        (id.into(), name)
    });
    let model = Param::read_only_text("model", tl!("Scanner"), caps.model.clone());
    (Settings { source, colour, dpi, paper }, vec![model, s, c, d, p])
}

pub(crate) fn open(app: &mut PdfCraftApp, ctx: &egui::Context) {
    if app.network_scan.active.is_some() {
        app.notify_tr("A scanner request is already running.");
        return;
    }
    let fields = DialogFields::from_pairs([("address", app.scanner_address.clone().unwrap_or_default())]);
    let dialog = HostedParamDialog::new(ctx, ADDRESS, fields, |f| {
        let params = vec![Param::new("address", tl!("Scanner address"), ParamKind::text(""))];
        let enabled = f.text("address").is_some_and(|v| !v.trim().is_empty());
        ParamDialog::new(ADDRESS, tl!("Create PDF from scanner"), params)
            .values(Bind::bound(f))
            .footer_note(tl!("Enter the local IP address or hostname of your network scanner.").to_string())
            .ok_label(tl!("Connect").into())
            .ok_enabled(enabled)
    });
    crate::dialogs::host::open(app, dialog);
}

fn options(app: &mut PdfCraftApp, ctx: &egui::Context, caps: Capabilities) {
    let dialog = HostedParamDialog::new(ctx, OPTIONS, DialogFields::new(), move |f| {
        let (_, params) = settings_form(f, &caps);
        ParamDialog::new(OPTIONS, tl!("Create PDF from scanner"), params).values(Bind::bound(f)).ok_label(tl!("Scan").into())
    });
    crate::dialogs::host::open(app, dialog);
}

fn start(app: &mut PdfCraftApp, label: String, can_cancel: bool) -> Arc<ScanProgress> {
    let progress = Arc::new(ScanProgress::default());
    app.network_scan.active = Some(progress.clone());
    app.network_scan.last_count = 0;
    notices::set_progress(app, ProgressKey::NetworkScan, ProgressNotice { label, fraction: 0.0, cancellable: can_cancel });
    progress
}

pub(crate) fn cancel(app: &mut PdfCraftApp) {
    if let Some(active) = &app.network_scan.active {
        active.stop.store(true, Ordering::Release);
        notices::set_progress(
            app,
            ProgressKey::NetworkScan,
            ProgressNotice { label: tl!("Cancelling scan…").to_string(), fraction: 0.0, cancellable: false },
        );
    }
}

fn combine(mut documents: Vec<Vec<u8>>) -> Result<Arc<Vec<u8>>, String> {
    if documents.len() == 1 {
        return documents.pop().map(Arc::new).ok_or_else(|| "The scanner delivered no PDF.".into());
    }
    let sources = documents.into_iter().map(|pdf| (String::new(), Arc::new(pdf), None)).collect::<Vec<_>>();
    pdfcraft_engine::Session::default().combine_ranges(&sources).map_err(|e| e.to_string())
}

pub(crate) fn pass(app: &mut PdfCraftApp, ctx: &egui::Context) {
    if let Some(answer) = app.dialogs.take_by_id::<HostedParamDialog>(dialog_id(ADDRESS)).and_then(|v| v.ok()) {
        let address = answer.fields.text("address").unwrap_or_default().trim().to_owned();
        start(app, tl!("Reading scanner settings…").to_string(), false);
        app.network_scan_jobs.submit((), Priority::VISIBLE, move |_| {
            let scanner = Scanner::new(&address)?;
            let caps = scanner.capabilities()?;
            Ok(Outcome::Connected(address, scanner, caps))
        });
    }
    if let Some(answer) = app.dialogs.take_by_id::<HostedParamDialog>(dialog_id(OPTIONS)) {
        if let (Some(mut answer), Some((scanner, caps))) = (answer.ok(), app.network_scan.connected.take()) {
            let (settings, _) = settings_form(&mut answer.fields, &caps);
            let progress = start(app, tl!("Waiting for the scanner…").to_string(), true);
            let wake = app.wake.clone();
            app.network_scan_jobs.submit((), Priority::VISIBLE, move |cancel| {
                let scan = scanner.acquire(
                    &caps,
                    settings,
                    || cancel.is_cancelled() || progress.stop.load(Ordering::Acquire),
                    |n| {
                        progress.received.store(n, Ordering::Release);
                        wake.wake();
                    },
                )?;
                Ok(Outcome::Scanned(combine(scan.documents)?, scan.warning))
            });
        }
    }
    if let Some(done) = app.network_scan_jobs.try_recv() {
        app.network_scan.active = None;
        notices::end_progress(app, ProgressKey::NetworkScan);
        match done.result {
            Ok(Outcome::Connected(address, scanner, caps)) => {
                app.scanner_address = Some(address);
                app.save_settings();
                app.network_scan.connected = Some((scanner, caps.clone()));
                options(app, ctx, caps);
            }
            Ok(Outcome::Scanned(bytes, warning)) => {
                if let Err(e) = app.open_new_document("Scan.pdf", bytes) {
                    app.notify_fmt("Could not open the scanned PDF: {error}", &[("error", &e)]);
                }
                if let Some(reason) = warning {
                    app.notify_fmt("Scan stopped. Complete transfers were kept. {reason}", &[("reason", &reason)]);
                }
            }
            Err(e) => app.notify_fmt("Scanner: {error}", &[("error", &e)]),
        }
    } else if let Some(active) = &app.network_scan.active {
        let n = active.received.load(Ordering::Acquire);
        if n != app.network_scan.last_count && !active.stop.load(Ordering::Acquire) {
            app.network_scan.last_count = n;
            let label = crate::i18n::fmt(tl!("Receiving scan… documents received: {count}"), &[("count", &n.to_string())]);
            notices::set_progress(app, ProgressKey::NetworkScan, ProgressNotice { label, fraction: 0.0, cancellable: true });
        }
    }
}
