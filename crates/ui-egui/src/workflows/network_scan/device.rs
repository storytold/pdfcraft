use super::{Outcome, combine, picker::Choice};
#[cfg(target_os = "linux")]
use pdfcraft_network_scan::linux_scan::SaneScanner as Driver;
#[cfg(windows)]
use pdfcraft_network_scan::windows_scan::WindowsScanner as Driver;
use pdfcraft_network_scan::{Capabilities, ScanEvent, Scanner, Settings};

pub(crate) struct Connection {
    network: Option<(Scanner, Capabilities)>,
    #[cfg(any(windows, target_os = "linux"))]
    native: Option<(Driver, Capabilities)>,
}

impl Connection {
    pub(super) fn open(choice: Choice) -> Outcome {
        let mut reason = tl!("No scan service available").to_string();
        let mut network = None;
        let mut saved = String::new();
        for address in &choice.addresses {
            match Scanner::new(address).and_then(|s| s.capabilities().map(|caps| (s, caps))) {
                Ok(device) => {
                    network = Some(device);
                    saved = address.clone();
                    break;
                }
                Err(error) => reason = error,
            }
        }
        #[cfg(any(windows, target_os = "linux"))]
        let native = choice.driver_device.as_ref().and_then(|(id, name, key)| match Driver::open(id, name) {
            Ok(device) => {
                if saved.is_empty() {
                    saved = key.clone();
                }
                Some(device)
            }
            Err(error) => {
                reason = error;
                None
            }
        });
        #[cfg(not(any(windows, target_os = "linux")))]
        let _ = &choice.driver_device;
        let connection = Self {
            network,
            #[cfg(any(windows, target_os = "linux"))]
            native,
        };
        let mut caps = connection.driver_caps().cloned();
        if let Some((_, network)) = &connection.network {
            match &mut caps {
                Some(combined) => combined.include(network),
                None => caps = Some(network.clone()),
            }
        }
        if let Some(caps) = caps {
            Outcome::Connected(saved, Box::new(connection), caps)
        } else {
            Outcome::ConnectionFailed { address: choice.addresses.into_iter().next().unwrap_or_default(), manual: choice.manual, reason }
        }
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
        let network = self.network.filter(|(_, caps)| caps.supports(settings));
        #[cfg(any(windows, target_os = "linux"))]
        if let Some((driver, caps)) = self.native
            && caps.supports(settings)
        {
            match driver.prepare(settings) {
                Ok(job) => {
                    // After submission an error must never cause a second physical scan.
                    let result = job.acquire(cancelled, &report)?;
                    report(ScanEvent::PreparingPdf);
                    #[cfg(windows)]
                    if result.pdf {
                        return Ok(Outcome::Scanned(combine(result.files.into_iter().map(|(_, bytes)| bytes).collect())?, None));
                    }
                    let resolution = if (1.0..=1200.0).contains(&result.dpi) {
                        pdfcraft_engine::ImageResolution::Dpi(result.dpi)
                    } else {
                        pdfcraft_engine::ImageResolution::Embedded
                    };
                    let pdf = pdfcraft_engine::Session::default()
                        .create_from_images_with_resolution(&result.files, resolution)
                        .map_err(|e| e.to_string())?;
                    #[cfg(windows)]
                    let warning = None;
                    #[cfg(target_os = "linux")]
                    let warning = result.warning;
                    return Ok(Outcome::Scanned(pdf, warning));
                }
                Err(cause) if network.is_none() => return Err(cause),
                Err(_) => {}
            }
        }
        let (scanner, caps) = network.ok_or("The scanner does not support these settings.")?;
        let result = scanner.acquire_with_progress(&caps, settings, cancelled, &report)?;
        report(ScanEvent::PreparingPdf);
        let pdf = combine(result.documents)?;
        Ok(Outcome::Scanned(pdf, result.warning))
    }
}
