use std::borrow::Cow;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::time::Duration;

use craft::behavior::{DisplayOrder, IconId, ItemSource, Selection};
use craft::theme::Variant;
use craft::ui::buttons::Button;
use craft::ui::contract::{Bind, Props as _, SelectMode, Show as _, ShowCollection as _, ShowContainer as _, Sizing};
use craft::ui::dialog::{Dialog, DialogId, DialogResult, DialogStack, StackDialog, dialog_id};
use craft::ui::list::{HueTarget, List, ListRow};
use craft::ui::primitives::IconSpec;
use craft::ui::sections::{DialogRole, FooterButton};
use craft::ui::style::DataColor;
use craft::ui::text::TextField;
use pdfcraft_network_scan::discovery::{self, Device};
#[cfg(target_os = "linux")]
use pdfcraft_network_scan::linux_scan as platform;
#[cfg(windows)]
use pdfcraft_network_scan::windows_scan as platform;

const KEY: &str = "create.scanner.devices";

enum Update {
    Printers(Vec<String>),
    #[cfg(any(windows, target_os = "linux"))]
    Installed(Result<Vec<(String, String)>, String>),
    Network(Vec<Device>),
    Finished(Result<(), String>),
}

struct Search {
    cancel: Arc<AtomicBool>,
    events: mpsc::Receiver<Update>,
}

impl Search {
    fn start(ctx: &egui::Context, printers: Option<crate::print_ui::PrinterSource>) -> Self {
        let (tx, events) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let stopped = cancel.clone();
        let wake = ctx.clone();
        let failed = tx.clone();
        let worker = std::thread::Builder::new().name("pdfcraft-device-discovery".into()).spawn(move || {
            let publish = |change| {
                let _ = tx.send(change);
                wake.request_repaint();
            };
            let queues = printers.map_or_else(pdfcraft_engine::print::spool::printer_queues, |list| list());
            publish(Update::Printers(queues.into_iter().map(|p| if p.description.is_empty() { p.name } else { p.description }).collect()));
            if stopped.load(Ordering::Acquire) {
                return;
            }
            let result = std::thread::scope(|scope| {
                #[cfg(any(windows, target_os = "linux"))]
                scope.spawn(|| publish(Update::Installed(platform::installed_until(|| stopped.load(Ordering::Acquire)).map_err(|e| e.to_string()))));
                #[cfg(not(any(windows, target_os = "linux")))]
                let _ = scope;
                discovery::browse(|| stopped.load(Ordering::Acquire), |found| publish(Update::Network(found)))
            });
            publish(Update::Finished(result));
        });
        if let Err(e) = worker {
            let _ = failed.send(Update::Finished(Err(e.to_string())));
        }
        Self { cancel, events }
    }
}

impl Drop for Search {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

struct Rows<'a>(&'a [Device]);
impl DisplayOrder<String> for Rows<'_> {
    fn len(&self) -> usize {
        self.0.len()
    }
    fn key(&self, at: usize) -> String {
        self.0[at].id.clone()
    }
    fn enabled(&self, at: usize) -> bool {
        self.0.get(at).is_some_and(Device::can_scan)
    }
    fn text(&self, at: usize) -> Option<Cow<'_, str>> {
        self.0.get(at).map(|d| Cow::Borrowed(d.name.as_str()))
    }
}
impl ItemSource<String> for Rows<'_> {}

pub(super) struct Choice {
    pub addresses: Vec<String>,
    pub manual: bool,
    pub driver_device: Option<(String, String, String)>,
}

pub(super) struct Picker {
    search: Search,
    printer_source: Option<crate::print_ui::PrinterSource>,
    searching: bool,
    printers: Vec<String>,
    installed: Vec<(String, String)>,
    network: Vec<Device>,
    rows: Vec<Device>,
    selected: Option<String>,
    saved: String,
    manual: bool,
    address: String,
    message: Option<String>,
    focus_address: bool,
}

impl Picker {
    pub(super) fn new(ctx: &egui::Context, saved: String, printers: Option<crate::print_ui::PrinterSource>, retry: Option<(bool, String)>) -> Self {
        let search = Search::start(ctx, printers.clone());
        let (manual, message) = retry.map_or((false, None), |(manual, error)| (manual, Some(error)));
        Self {
            search,
            printer_source: printers,
            searching: true,
            printers: Vec::new(),
            installed: Vec::new(),
            network: Vec::new(),
            rows: Vec::new(),
            selected: None,
            address: if saved.starts_with("wia:") || saved.starts_with("sane:") { String::new() } else { saved.clone() },
            saved,
            manual,
            message,
            focus_address: manual,
        }
    }

    fn poll(&mut self) {
        let mut changed = false;
        while let Ok(event) = self.search.events.try_recv() {
            match event {
                #[cfg(any(windows, target_os = "linux"))]
                Update::Installed(Ok(devices)) => {
                    self.installed = devices;
                    changed = true;
                }
                #[cfg(any(windows, target_os = "linux"))]
                Update::Installed(Err(error)) => {
                    self.message = Some(crate::i18n::fmt(tl!("Scanner driver discovery: {error}"), &[("error", &error)]))
                }
                Update::Printers(p) => {
                    self.printers = p;
                    changed = true;
                }
                Update::Network(n) => {
                    self.network = n;
                    changed = true;
                }
                Update::Finished(result) => {
                    self.searching = false;
                    if let Err(e) = result {
                        self.message = Some(crate::i18n::fmt(tl!("Network discovery: {error}"), &[("error", &e)]));
                    }
                }
            }
        }
        if changed {
            #[cfg(target_os = "linux")]
            let merge = discovery::with_sane;
            #[cfg(not(target_os = "linux"))]
            let merge = discovery::with_installed;
            self.rows = merge(self.network.clone(), &self.printers, &self.installed);
            self.prefer_available();
        }
    }

    fn prefer_available(&mut self) {
        if !self.manual && self.selected_device().is_none() {
            let mut scanners = self.rows.iter().filter(|d| d.can_scan());
            self.selected = scanners
                .clone()
                .find(|d| d.id == self.saved || d.addresses.contains(&self.saved))
                .or_else(|| {
                    let first = scanners.next()?;
                    scanners.next().is_none().then_some(first)
                })
                .map(|d| d.id.clone());
        }
    }

    fn selected_device(&self) -> Option<&Device> {
        let id = self.selected.as_ref()?;
        self.rows.iter().find(|d| d.can_scan() && &d.id == id)
    }

    fn device_list(&mut self, ui: &mut egui::Ui) {
        let mut selection = Selection::new(self.selected.clone().into_iter().collect(), self.selected.clone(), self.selected.clone());
        let accent = DataColor::new(ui.visuals().hyperlink_color);
        List::<String>::new(tl!("Available devices"))
            .select(SelectMode::Single)
            .sizing(Sizing::FillWidth)
            .max_rows(6)
            .selection(Bind::bound(&mut selection))
            .show_items(ui, &Rows(&self.rows), &mut |key, item| {
                let Some(d) = self.rows.iter().find(|d| &d.id == key) else {
                    return ListRow::new("");
                };
                let icon = if d.can_scan() { "scan-text" } else { "printer" };
                let detail = match (d.can_scan(), d.printer) {
                    (true, true) => tl!("Printer and scanner"),
                    (true, false) => tl!("Scanner"),
                    (false, _) => tl!("No scan service available"),
                };
                let row = ListRow::new(d.name.clone())
                    .detail(detail)
                    .icon(IconSpec::svg(IconId::new(icon)))
                    .strong(d.can_scan())
                    .state(item.row.clone())
                    .enabled(d.can_scan());
                if d.can_scan() { row.hue(accent, HueTarget::Icon) } else { row }
            });
        let picked = selection.items.first().filter(|key| self.rows.iter().any(|d| d.can_scan() && &d.id == *key)).cloned();
        if picked != self.selected && picked.is_some() {
            self.manual = false;
            self.selected = picked;
        }
    }
}

impl StackDialog for Picker {
    type Result = Choice;
    fn id(&self) -> DialogId {
        dialog_id(KEY)
    }
    fn key(&self) -> Option<&str> {
        Some(KEY)
    }
    fn show(&mut self, ui: &mut egui::Ui, _: &DialogStack) -> Option<DialogResult<Choice>> {
        self.poll();
        let mut accept = FooterButton::new(if self.manual { tl!("Connect") } else { tl!("Use scanner") }, DialogRole::Accept);
        accept.set_enabled(if self.manual { !self.address.trim().is_empty() } else { self.selected_device().is_some() });
        let shown =
            Dialog::new(tl!("Create PDF from scanner")).buttons([accept, FooterButton::new(tl!("Cancel"), DialogRole::Cancel)]).show(ui, |ui, _| {
                let em = ui.text_style_height(&egui::TextStyle::Body);
                ui.set_width((em * 30.0).min((ui.ctx().content_rect().width() - em * 3.0).max(em * 9.0)));
                ui.horizontal(|ui| {
                    ui.strong(tl!("Available devices"));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if Button::new(tl!("Refresh"))
                            .icon(IconId::new("rotate_cw"))
                            .variant(Variant::GHOST)
                            .enabled(!self.searching)
                            .show(ui)
                            .clicked()
                        {
                            self.search = Search::start(ui.ctx(), self.printer_source.clone());
                            self.searching = true;
                            self.message = None;
                            self.network.clear();
                            self.printers.clear();
                            self.installed.clear();
                            self.rows.clear();
                        }
                        if self.searching {
                            ui.spinner();
                        }
                    });
                });
                if self.rows.is_empty() {
                    ui.label(if self.searching { tl!("Looking for printers and scanners…") } else { tl!("No printers or scanners found.") });
                } else {
                    self.device_list(ui);
                }
                if let Some(message) = &self.message {
                    ui.label(message);
                }
                ui.separator();
                let arrow = if self.manual { "chevron_down" } else { "chevron_right" };
                if Button::new(tl!("Enter an IP address or hostname")).icon(IconId::new(arrow)).variant(Variant::GHOST).show(ui).clicked() {
                    self.manual = !self.manual;
                    self.focus_address = self.manual;
                    if self.manual {
                        self.selected = None;
                    } else {
                        self.prefer_available();
                    }
                }
                if self.manual {
                    let field = TextField::new(tl!("Scanner address"), Bind::bound(&mut self.address)).limit(512).show(ui);
                    if std::mem::take(&mut self.focus_address) {
                        field.response.request_focus();
                    }
                }
            });
        if self.searching {
            ui.ctx().request_repaint_after(Duration::from_millis(150));
        }
        shown.output.result(|| Choice {
            manual: self.manual,
            driver_device: self
                .selected_device()
                .filter(|_| !self.manual)
                .and_then(|d| Some((d.installed_id()?.to_owned(), d.name.clone(), d.id.clone()))),
            addresses: if self.manual {
                vec![self.address.trim().into()]
            } else {
                self.selected_device().map(|d| d.addresses.clone()).unwrap_or_default()
            },
        })
    }
}
