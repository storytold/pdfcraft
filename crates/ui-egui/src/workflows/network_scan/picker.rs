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
use craft::ui::contract::{ActivateOn, Bind, CollectionEvent, Props as _, SelectMode, Show as _, ShowCollection as _, ShowContainer as _, Sizing};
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
    Printers(Vec<(String, String)>),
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
    fn start(ctx: &egui::Context, printers: Option<crate::print_ui::PrinterSource>, devices: Option<Vec<Device>>) -> Self {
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
            publish(Update::Printers(queues.into_iter().map(|p| (p.name, p.description)).collect()));
            if stopped.load(Ordering::Acquire) {
                return;
            }
            if let Some(devices) = devices {
                publish(Update::Network(devices));
                publish(Update::Finished(Ok(())));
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
    pub services: Vec<Vec<String>>,
    pub manual: bool,
    pub driver_device: Option<(String, String, String)>,
}

pub(super) struct Picker {
    search: Search,
    printer_source: Option<crate::print_ui::PrinterSource>,
    scanner_devices: Option<Vec<Device>>,
    searching: bool,
    printers: Vec<(String, String)>,
    installed: Vec<(String, String)>,
    network: Vec<Device>,
    rows: Vec<Device>,
    selected: Option<String>,
    explicit: Option<Device>,
    saved: String,
    manual: bool,
    address: String,
    message: Option<String>,
    focus_address: bool,
}

impl Picker {
    pub(super) fn new(
        ctx: &egui::Context,
        saved: String,
        printers: Option<crate::print_ui::PrinterSource>,
        devices: Option<Vec<Device>>,
        retry: Option<(bool, String)>,
    ) -> Self {
        let search = Search::start(ctx, printers.clone(), devices.clone());
        let (manual, message) = retry.map_or((false, None), |(manual, error)| (manual, Some(error)));
        Self {
            search,
            printer_source: printers,
            scanner_devices: devices,
            searching: true,
            printers: Vec::new(),
            installed: Vec::new(),
            network: Vec::new(),
            rows: Vec::new(),
            selected: None,
            explicit: None,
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
            let devices = merge(self.network.clone(), &[], &self.installed);
            self.rows = discovery::add_queues(devices, self.printers.iter().map(|(name, description)| (name.as_str(), description.as_str())));
            self.prefer_available();
        }
    }

    fn prefer_available(&mut self) {
        if self.manual {
            return;
        }
        let scanners = self.rows.iter().filter(|d| d.can_scan());
        fn unique<'a>(mut matches: impl Iterator<Item = &'a Device>) -> Option<String> {
            let first = matches.next()?;
            matches.next().is_none().then(|| first.id.clone())
        }
        if let Some(chosen) = &self.explicit {
            self.selected = scanners.clone().find(|d| d.id == chosen.id).map(|d| d.id.clone()).or_else(|| {
                unique(scanners.clone().filter(|d| {
                    let different_uuid = d.id.starts_with("uuid:") && chosen.id.starts_with("uuid:");
                    let different_driver = d.installed_id().zip(chosen.installed_id()).is_some_and(|(a, b)| a != b);
                    !different_uuid && !different_driver && d.addresses.iter().any(|address| chosen.addresses.contains(address))
                }))
            });

            return;
        }
        let saved = unique(scanners.clone().filter(|d| d.id == self.saved || d.addresses.contains(&self.saved)));
        self.selected = saved.or_else(|| self.selected_device().map(|d| d.id.clone())).or_else(|| unique(scanners));
    }

    fn choose(&mut self, id: &str) {
        if let Some(device) = self.rows.iter().find(|d| d.can_scan() && d.id == id) {
            self.manual = false;
            self.selected = Some(device.id.clone());
            self.explicit = Some(device.clone());
        }
    }

    fn can_accept(&self) -> bool {
        if self.manual {
            return !self.address.trim().is_empty();
        }
        // Later replies may expose the same address on a second link.
        self.selected_device().is_some_and(|d| !self.searching || d.addresses.is_empty())
    }

    fn selected_device(&self) -> Option<&Device> {
        let id = self.selected.as_ref()?;
        self.rows.iter().find(|d| d.can_scan() && &d.id == id)
    }

    fn device_list(&mut self, ui: &mut egui::Ui) {
        let mut selection = Selection::new(self.selected.clone().into_iter().collect(), self.selected.clone(), self.selected.clone());
        let accent = DataColor::new(ui.visuals().hyperlink_color);
        let shown = List::<String>::new(tl!("Available devices"))
            .select(SelectMode::Single)
            .activate(ActivateOn::Click)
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
                    .detail(if d.id.starts_with("queue:") && !d.model.is_empty() && d.model != d.name {
                        format!("{detail} · {}", d.model)
                    } else {
                        detail.to_string()
                    })
                    .icon(IconSpec::svg(IconId::new(icon)))
                    .strong(d.can_scan())
                    .state(item.row.clone())
                    .enabled(d.can_scan());
                if d.can_scan() { row.hue(accent, HueTarget::Icon) } else { row }
            });
        let activated = shown.events.iter().find_map(|event| match event {
            CollectionEvent::Activate(key) => Some(key),
            _ => None,
        });
        if let Some(key) = activated.or_else(|| selection.items.first().filter(|key| self.selected.as_ref() != Some(key))) {
            self.choose(key);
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
        accept.set_enabled(self.can_accept());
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
                            self.search = Search::start(ui.ctx(), self.printer_source.clone(), self.scanner_devices.clone());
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
        shown
            .output
            .result(|| Choice {
                manual: self.manual,
                driver_device: self
                    .selected_device()
                    .filter(|_| !self.manual)
                    .and_then(|d| Some((d.installed_id()?.to_owned(), d.name.clone(), d.id.clone()))),
                services: if self.manual {
                    vec![vec![self.address.trim().into()]]
                } else {
                    self.selected_device()
                        .map(|d| if d.services.is_empty() { vec![d.addresses.clone()] } else { d.services.clone() })
                        .unwrap_or_default()
                },
            })
            .filter(|result| !matches!(result, DialogResult::Ok(_)) || self.can_accept())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn device(id: &str, address: &str) -> Device {
        Device {
            id: id.into(),
            name: id.into(),
            model: String::new(),
            printer: true,
            addresses: vec![address.into()],
            services: vec![vec![address.into()]],
            windows_id: None,
            #[cfg(target_os = "linux")]
            sane_id: None,
        }
    }
    fn picker() -> Picker {
        let (_, events) = mpsc::channel();
        Picker {
            search: Search { cancel: Arc::default(), events },
            printer_source: None,
            scanner_devices: None,
            searching: false,
            printers: vec![],
            installed: vec![],
            network: vec![],
            rows: vec![],
            selected: None,
            explicit: None,
            saved: "addr-b".into(),
            manual: false,
            address: String::new(),
            message: None,
            focus_address: false,
        }
    }
    #[test]
    fn a_single_click_on_the_highlighted_row_keeps_the_users_choice() {
        use egui::accesskit::Role;
        use egui_kittest::{Harness, kittest::Queryable as _};
        let mut p = picker();
        p.rows.push(device("a", "addr-a"));
        p.prefer_available();
        let mut installed = false;
        let mut h = Harness::builder().with_size(egui::vec2(500.0, 330.0)).build_ui_state(
            move |ui, picker: &mut Picker| {
                if !installed {
                    crate::PdfCraftApp::install_runtime(ui.ctx());
                    installed = true;
                }
                picker.device_list(ui);
            },
            p,
        );
        h.run_steps(3);
        h.get_by_role(Role::ListItem).click();
        h.run_steps(3);
        let p = h.state_mut();
        p.rows.push(device("b", "addr-b"));
        p.prefer_available();
        assert_eq!(p.selected_device().unwrap().addresses, ["addr-a"]);
    }

    #[test]
    fn late_saved_device_replaces_only_an_automatic_choice() {
        for explicit in [false, true] {
            let mut p = picker();
            p.rows.push(device("a", "addr-a"));
            p.prefer_available();
            if explicit {
                p.choose("a");
            }
            p.rows.push(device("b", "addr-b"));
            p.prefer_available();
            assert_eq!(p.selected_device().unwrap().addresses[0], if explicit { "addr-a" } else { "addr-b" });
            p.rows[0].id = "uuid:enriched".into();
            p.prefer_available();
            assert_eq!(p.selected_device().unwrap().addresses[0], if explicit { "addr-a" } else { "addr-b" });
            p.manual = true;
            p.address = "typed.local".into();
            p.prefer_available();
            assert!(p.manual && p.address == "typed.local");
        }
        let mut p = picker();
        p.rows = vec![device("b", "addr-b"), device("a", "addr-a")];
        p.prefer_available();
        assert_eq!(p.selected_device().unwrap().id, "b");
        p.choose("a");
        p.rows = vec![device("uuid:1", "addr-a"), device("uuid:2", "addr-a")];
        p.prefer_available();
        assert!(p.selected_device().is_none());
    }

    #[test]
    fn explicit_endpoint_survives_a_provisional_uuid_merge() {
        let mut p = picker();
        p.rows = vec![device("mdns:a", "addr-a")];
        p.choose("mdns:a");
        p.searching = true;
        assert!(!p.can_accept());
        p.searching = false;
        assert!(p.can_accept());
        let mut merged = device("uuid:b", "addr-b");
        merged.addresses.push("addr-a".into());
        p.rows = vec![merged];
        p.prefer_available();
        assert_eq!(p.selected_device().unwrap().id, "uuid:b");
        p.rows = vec![device("uuid:b", "addr-b"), device("uuid:a", "addr-a")];
        p.prefer_available();
        assert_eq!(p.selected_device().unwrap().id, "uuid:a");
    }
}
