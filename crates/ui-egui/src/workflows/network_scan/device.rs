use super::{Outcome, combine, picker::Choice};
#[cfg(target_os = "linux")]
use pdfcraft_network_scan::linux_scan::SaneScanner as Driver;
#[cfg(windows)]
use pdfcraft_network_scan::windows_scan::WindowsScanner as Driver;
use pdfcraft_network_scan::{Capabilities, ScanEvent, Scanner, Settings};

pub(crate) struct Connection {
    network: Vec<(Scanner, Capabilities)>,
    #[cfg(any(windows, target_os = "linux"))]
    native: Option<(Driver, Capabilities)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Route {
    Driver,
    Network,
}

pub(super) fn preferred(duplex: bool, driver: bool, network: bool) -> Option<Route> {
    if duplex && network {
        Some(Route::Network)
    } else if driver {
        Some(Route::Driver)
    } else if network {
        Some(Route::Network)
    } else {
        None
    }
}

#[cfg(any(windows, target_os = "linux"))]
fn after_prepare<J, T>(
    job: Result<J, String>,
    acquire: impl FnOnce(J) -> Result<T, String>,
    network: Option<impl FnOnce() -> Result<T, String>>,
) -> Result<T, String> {
    match job {
        Ok(job) => acquire(job),
        Err(reason) => match network {
            Some(scan) => scan(),
            None => Err(reason),
        },
    }
}

fn inspect_network(services: &[Vec<String>], deadline: std::time::Instant) -> (Vec<(Scanner, Capabilities)>, String, String) {
    let mut reason = tl!("No scan service available").to_string();
    let mut network = Vec::new();
    let mut saved = String::new();
    for (index, aliases) in services.iter().enumerate() {
        let now = std::time::Instant::now();
        let service_deadline = now + deadline.saturating_duration_since(now) / (services.len() - index) as u32;
        for (i, address) in aliases.iter().enumerate() {
            let timeout = service_deadline.saturating_duration_since(std::time::Instant::now()) / (aliases.len() - i) as u32;
            if timeout.is_zero() {
                break;
            }
            match Scanner::new(address).and_then(|s| s.capabilities_with_timeout(timeout).map(|caps| (s, caps))) {
                Ok(device) => {
                    network.push(device);
                    if saved.is_empty() {
                        saved = address.clone();
                    }
                    break;
                }
                Err(error) => reason = error,
            }
        }
    }
    (network, saved, reason)
}

impl Connection {
    pub(super) fn open(choice: Choice) -> Outcome {
        Self::open_until(choice, std::time::Instant::now() + std::time::Duration::from_secs(10))
    }

    fn open_until(choice: Choice, deadline: std::time::Instant) -> Outcome {
        #[cfg(any(windows, target_os = "linux"))]
        let (network_result, native_result) = std::thread::scope(|scope| {
            let probing = scope.spawn(|| inspect_network(&choice.services, deadline));
            let native = choice.driver_device.as_ref().map(|(id, name, _)| Driver::open_until(id, name, || std::time::Instant::now() >= deadline));
            let network = probing.join().unwrap_or_else(|_| (Vec::new(), String::new(), tl!("Could not read network scanner settings").to_string()));
            (network, native)
        });
        #[cfg(not(any(windows, target_os = "linux")))]
        let network_result = inspect_network(&choice.services, deadline);
        let (network, saved, reason) = network_result;
        #[cfg(any(windows, target_os = "linux"))]
        let (native, saved, reason) = match native_result {
            Some(Ok(driver)) => {
                let saved = if saved.is_empty() { choice.driver_device.as_ref().map(|(_, _, key)| key.clone()).unwrap_or_default() } else { saved };
                (Some(driver), saved, reason)
            }
            Some(Err(error)) => (None, saved, error),
            None => (None, saved, reason),
        };
        let connection = Self {
            network,
            #[cfg(any(windows, target_os = "linux"))]
            native,
        };
        let mut caps = connection.driver_caps().cloned();
        for (_, network) in &connection.network {
            match &mut caps {
                Some(combined) => combined.include(network),
                None => caps = Some(network.clone()),
            }
        }
        if let Some(caps) = caps {
            Outcome::Connected(saved, Box::new(connection), caps)
        } else {
            Outcome::ConnectionFailed { address: choice.services.into_iter().flatten().next().unwrap_or_default(), manual: choice.manual, reason }
        }
    }

    pub(super) fn network_caps(&self) -> Option<Capabilities> {
        let mut all = self.network.iter().map(|(_, caps)| caps);
        let mut caps = all.next()?.clone();
        for extra in all {
            caps.include(extra);
        }
        Some(caps)
    }

    pub(super) fn driver_caps(&self) -> Option<&Capabilities> {
        #[cfg(any(windows, target_os = "linux"))]
        {
            self.native.as_ref().map(|(_, caps)| caps)
        }
        #[cfg(not(any(windows, target_os = "linux")))]
        {
            None
        }
    }

    pub(super) fn scan(self, settings: Settings, cancelled: impl Fn() -> bool + Sync, report: impl Fn(ScanEvent) + Sync) -> Result<Outcome, String> {
        let route = preferred(
            settings.source == pdfcraft_network_scan::Source::Duplex,
            self.driver_caps().is_some_and(|c| c.supports(settings)),
            self.network.iter().any(|(_, c)| c.supports(settings)),
        );
        let network = self.network.into_iter().find(|(_, caps)| caps.supports(settings)).map(|(scanner, caps)| {
            let (cancelled, report) = (&cancelled, &report);
            move || {
                let scanner = scanner.with_pdf_inspector(|pdf| {
                    let bytes = std::sync::Arc::new(pdf);
                    let pages = pdfcraft_engine::Session::default()
                        .page_count_of("Scan.pdf", &bytes)
                        .map_err(|e| format!("Could not read the scanned PDF: {e}"))?;
                    if pages == 0 {
                        return Err("The scanner delivered a PDF with no pages.".into());
                    }
                    Ok((std::sync::Arc::unwrap_or_clone(bytes), pages))
                });
                let result = scanner.acquire_with_progress(&caps, settings, cancelled, report)?;
                report(ScanEvent::PreparingPdf);
                Ok(Outcome::Scanned(combine(result.documents)?, result.warning))
            }
        });
        #[cfg(any(windows, target_os = "linux"))]
        if route == Some(Route::Driver)
            && let Some((driver, _)) = self.native
        {
            #[cfg(target_os = "linux")]
            let prepared = driver.prepare_until(settings, &cancelled);
            #[cfg(windows)]
            let prepared = driver.prepare(settings);
            if cancelled() {
                return Err("Scan cancelled.".into());
            }
            return after_prepare(
                prepared,
                |job| {
                    // After submission an error must never cause a second physical scan.
                    let result = job.acquire(&cancelled, &report)?;
                    report(ScanEvent::PreparingPdf);
                    #[cfg(windows)]
                    if result.pdf {
                        return Ok(Outcome::Scanned(combine(result.files.into_iter().map(|(_, bytes)| bytes).collect())?, result.warning));
                    }
                    let resolution = if (1.0..=1200.0).contains(&result.dpi) {
                        pdfcraft_engine::ImageResolution::Dpi(result.dpi)
                    } else {
                        pdfcraft_engine::ImageResolution::Embedded
                    };
                    let pdf = pdfcraft_engine::Session::default()
                        .create_from_scanned_images(&result.files, resolution, 512 * 1024 * 1024)
                        .map_err(|e| e.to_string())?;
                    Ok(Outcome::Scanned(pdf, result.warning))
                },
                network,
            );
        }
        if route == Some(Route::Network)
            && let Some(scan) = network
        {
            return scan();
        }
        Err("The scanner does not support these settings.".into())
    }
}

#[cfg(all(test, any(windows, target_os = "linux")))]
mod tests {
    use super::*;
    #[test]
    fn separate_services_supply_their_own_settings() {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;
        fn service(source: &'static str) -> (String, std::thread::JoinHandle<()>) {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let address = format!("http://{}", listener.local_addr().unwrap());
            let worker = std::thread::spawn(move || {
                listener.set_nonblocking(true).unwrap();
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(4);
                let mut stream = loop {
                    match listener.accept() {
                        Ok((stream, _)) => break stream,
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock && std::time::Instant::now() < deadline => {
                            std::thread::sleep(std::time::Duration::from_millis(5))
                        }
                        Err(e) => panic!("missing capability request for {source}: {e}"),
                    }
                };
                stream.set_nonblocking(false).unwrap();
                stream.set_read_timeout(Some(std::time::Duration::from_secs(2))).unwrap();
                for line in BufReader::new(&stream).lines() {
                    if line.unwrap().is_empty() {
                        break;
                    }
                }
                let xml = format!(
                    r#"<s:ScannerCapabilities xmlns:s="http://schemas.hp.com/imaging/escl/2011/05/03" xmlns:p="http://www.pwg.org/schemas/2010/12/sm"><p:Version>2.6</p:Version><s:{source}><s:MaxWidth>2550</s:MaxWidth><s:MaxHeight>3300</s:MaxHeight><s:SettingProfile><s:ColorMode>Grayscale8</s:ColorMode><p:DocumentFormat>application/pdf</p:DocumentFormat><s:DiscreteResolution><s:XResolution>300</s:XResolution><s:YResolution>300</s:YResolution></s:DiscreteResolution></s:SettingProfile></s:{source}></s:ScannerCapabilities>"#
                );
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{xml}", xml.len()).unwrap();
            });
            (address, worker)
        }
        let (simplex, first) = service("AdfSimplexInputCaps");
        let (duplex, second) = service("AdfDuplexInputCaps");
        // The first alias accepts connections but never sends capabilities.
        let silent = TcpListener::bind("127.0.0.1:0").unwrap();
        let slow = format!("http://{}", silent.local_addr().unwrap());
        let choice = Choice { services: vec![vec![slow, simplex], vec![duplex]], manual: false, driver_device: None };
        let Outcome::Connected(_, connection, caps) = Connection::open_until(choice, std::time::Instant::now() + std::time::Duration::from_secs(2))
        else {
            panic!("expected both advertised services")
        };
        assert_eq!(connection.network.len(), 2);
        first.join().unwrap();
        second.join().unwrap();
        for source in [pdfcraft_network_scan::Source::Feeder, pdfcraft_network_scan::Source::Duplex] {
            assert!(caps.supports(Settings {
                source,
                colour: pdfcraft_network_scan::Colour::Gray,
                dpi: 300,
                paper: pdfcraft_network_scan::Paper::Full
            }));
        }
    }
    #[test]
    fn driver_precedence_and_single_job_submission() {
        assert_eq!(preferred(false, true, true), Some(Route::Driver));
        assert_eq!(preferred(true, true, true), Some(Route::Network));
        assert_eq!(preferred(true, true, false), Some(Route::Driver));
        assert_eq!(preferred(true, false, true), Some(Route::Network));
        assert_eq!(preferred(true, false, false), None);
        assert_eq!(after_prepare(Err::<(), _>("prepare".into()), |_| panic!(), Some(|| Ok(2))), Ok(2));
        assert_eq!(after_prepare(Ok(()), |_| Err::<(), _>("submitted".into()), Some(|| panic!("second job"))), Err("submitted".into()));
        assert_eq!(after_prepare(Ok(()), |_| Ok(1), Some(|| panic!("second job"))), Ok(1));
    }
}
