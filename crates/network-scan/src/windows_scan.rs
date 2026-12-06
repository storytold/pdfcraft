//! Installed WIA scanners, including USB devices, through Windows.Devices.Scanners.
use std::fs;
use std::io::Read;
use std::path::Path;
use std::sync::{
    Arc,
    atomic::{AtomicU32, Ordering},
};
use std::time::{Duration, Instant};

use windows::Devices::Enumeration::DeviceInformation;
use windows::Devices::Scanners::{
    IImageScannerSourceConfiguration, ImageScanner, ImageScannerAutoCroppingMode, ImageScannerColorMode, ImageScannerFormat, ImageScannerResolution,
    ImageScannerScanSource,
};
use windows::Foundation::{Rect, Size};
use windows::Storage::StorageFolder;
use windows::core::{HSTRING, Interface};
use windows_future::{AsyncOperationProgressHandler, AsyncStatus};

use crate::capabilities::Profile;
use crate::{Capabilities, Colour, ScanEvent, Settings, Source};

pub fn installed() -> windows::core::Result<Vec<(String, String)>> {
    installed_until(|| false)
}

pub fn installed_until(cancelled: impl Fn() -> bool) -> windows::core::Result<Vec<(String, String)>> {
    let query = DeviceInformation::FindAllAsyncAqsFilter(&ImageScanner::GetDeviceSelector()?)?;
    let deadline = Instant::now() + Duration::from_secs(10);
    while query.Status()? == AsyncStatus::Started {
        if cancelled() {
            let _ = query.Cancel();
            return Ok(Vec::new());
        }
        if Instant::now() >= deadline {
            let _ = query.Cancel();
            return Err(windows::core::Error::new(windows::core::HRESULT(0x800705B4u32 as i32), "Windows scanner enumeration timed out."));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let list = query.GetResults()?;
    let mut devices = Vec::new();
    for i in 0..list.Size()? {
        let item = list.GetAt(i)?;
        if item.IsEnabled()? {
            devices.push((item.Id()?.to_string(), item.Name()?.to_string()));
        }
    }
    Ok(devices)
}

fn color(value: Colour) -> ImageScannerColorMode {
    match value {
        Colour::Colour => ImageScannerColorMode::Color,
        Colour::Gray => ImageScannerColorMode::Grayscale,
        Colour::Mono => ImageScannerColorMode::Monochrome,
    }
}

fn extent(size: Size) -> (u32, u32) {
    ((300.0 * size.Width).round() as u32, (300.0 * size.Height).round() as u32)
}

fn format(config: &IImageScannerSourceConfiguration) -> Option<ImageScannerFormat> {
    [
        ImageScannerFormat::Png,
        ImageScannerFormat::Jpeg,
        ImageScannerFormat::Tiff,
        ImageScannerFormat::Pdf,
        ImageScannerFormat::DeviceIndependentBitmap,
    ]
    .into_iter()
    .find(|f| config.IsFormatSupported(*f).unwrap_or(false))
}

#[derive(Clone, Debug)]
pub struct WindowsScanner {
    device: ImageScanner,
}

pub struct WindowsScan {
    pub files: Vec<(String, Vec<u8>)>,
    pub warning: Option<String>,
    pub pdf: bool,
    pub dpi: f64,
}

impl WindowsScanner {
    pub fn open(id: &str, name: &str) -> Result<(Self, Capabilities), String> {
        let op = ImageScanner::FromIdAsync(&HSTRING::from(id)).map_err(|e| e.to_string())?;
        let deadline = Instant::now() + Duration::from_secs(10);
        while op.Status().map_err(|e| e.to_string())? == AsyncStatus::Started {
            if Instant::now() >= deadline {
                let _ = op.Cancel();
                return Err("Windows timed out opening the selected scanner.".into());
            }
            std::thread::sleep(Duration::from_millis(40));
        }
        let device = op.GetResults().map_err(|e| e.to_string())?;
        let scanner = Self { device };
        let mut caps = Capabilities { model: name.to_owned(), version: String::new(), profiles: Vec::new() };
        for mode in [Source::Glass, Source::Feeder, Source::Duplex] {
            if let Ok(Some(profile)) = scanner.profile(mode) {
                caps.profiles.push(profile);
            }
        }
        if caps.profiles.is_empty() {
            return Err("The Windows scanner driver did not offer a supported image format and scan area.".into());
        }
        Ok((scanner, caps))
    }

    fn config(&self, source: Source) -> windows::core::Result<IImageScannerSourceConfiguration> {
        match source {
            Source::Glass => self.device.FlatbedConfiguration()?.cast(),
            Source::Feeder | Source::Duplex => self.device.FeederConfiguration()?.cast(),
        }
    }

    fn profile(&self, mode: Source) -> windows::core::Result<Option<Profile>> {
        let source = if mode == Source::Glass { ImageScannerScanSource::Flatbed } else { ImageScannerScanSource::Feeder };
        if !self.device.IsScanSourceSupported(source)? || (mode == Source::Duplex && !self.device.FeederConfiguration()?.CanScanDuplex()?) {
            return Ok(None);
        }
        let cfg = self.config(mode)?;
        if format(&cfg).is_none() {
            return Ok(None);
        }
        let low = cfg.MinResolution()?;
        let high = cfg.MaxResolution()?;
        let min_dpi = low.DpiX.max(low.DpiY).ceil() as u32;
        let max_dpi = high.DpiX.min(high.DpiY).floor() as u32;
        let mut resolutions = vec![min_dpi, 75, 100, 150, 200, 300, 400, 600, 1200, max_dpi];
        if let Ok(dpi) = cfg.DesiredResolution() {
            resolutions.push(dpi.DpiX.round() as u32);
        }
        resolutions.retain(|dpi| *dpi > 0 && *dpi >= min_dpi && *dpi <= max_dpi);
        resolutions.sort_unstable();
        resolutions.dedup();
        let colours: Vec<_> =
            [Colour::Colour, Colour::Gray, Colour::Mono].into_iter().filter(|c| cfg.IsColorModeSupported(color(*c)).unwrap_or(false)).collect();
        let min = extent(cfg.MinScanArea()?);
        let max = extent(cfg.MaxScanArea()?);
        Ok((!colours.is_empty() && !resolutions.is_empty() && max.0 > 0 && max.1 > 0).then_some(Profile {
            mode,
            min,
            max,
            colours,
            resolutions: resolutions.into(),
        }))
    }

    fn configure(&self, s: Settings) -> Result<(ImageScannerScanSource, ImageScannerFormat, f64), String> {
        let cfg = self.config(s.source).map_err(|e| e.to_string())?;
        let fmt = format(&cfg).ok_or("No supported Windows scan format.")?;
        let configure = || -> windows::core::Result<_> {
            let source = if s.source == Source::Glass {
                ImageScannerScanSource::Flatbed
            } else {
                let feeder = self.device.FeederConfiguration()?;
                if feeder.CanScanDuplex()? {
                    feeder.SetDuplex(s.source == Source::Duplex)?;
                }
                feeder.SetMaxNumberOfPages(0)?;
                ImageScannerScanSource::Feeder
            };
            cfg.SetFormat(fmt)?;
            cfg.SetColorMode(color(s.colour))?;
            cfg.SetDesiredResolution(ImageScannerResolution { DpiX: s.dpi as f32, DpiY: s.dpi as f32 })?;
            if cfg.IsAutoCroppingModeSupported(ImageScannerAutoCroppingMode::Disabled)? {
                cfg.SetAutoCroppingMode(ImageScannerAutoCroppingMode::Disabled)?;
            }
            let maximum = cfg.MaxScanArea()?;
            let (w, h) = s.paper.dimensions(extent(maximum));
            cfg.SetSelectedScanRegion(Rect {
                X: 0.0,
                Y: 0.0,
                Width: (w as f32 / 300.0).min(maximum.Width),
                Height: (h as f32 / 300.0).min(maximum.Height),
            })?;
            Ok((source, fmt, cfg.ActualResolution()?))
        };
        let (source, fmt, actual) = configure().map_err(|e| e.to_string())?;
        if (actual.DpiX - s.dpi as f32).abs() > 0.5 || (actual.DpiY - s.dpi as f32).abs() > 0.5 {
            return Err(format!("The Windows driver selected {} by {} dpi for the requested {} dpi.", actual.DpiX, actual.DpiY, s.dpi));
        }
        Ok((source, fmt, actual.DpiX as f64))
    }

    /// Configure before submitting, so another transport can safely supply a setting the driver refuses.
    pub fn prepare(&self, settings: Settings) -> Result<WindowsJob, String> {
        let (source, format, dpi) = self.configure(settings)?;
        Ok(WindowsJob { device: self.device.clone(), source, format, dpi })
    }
}

pub struct WindowsJob {
    device: ImageScanner,
    source: ImageScannerScanSource,
    format: ImageScannerFormat,
    dpi: f64,
}

fn file_counter(count: Arc<AtomicU32>) -> AsyncOperationProgressHandler<windows::Devices::Scanners::ImageScannerScanResult, u32> {
    AsyncOperationProgressHandler::new(move |_, n| {
        count.fetch_max(*n, Ordering::Release);
        Ok(())
    })
}

fn spool_measurement(folder: &Path, files: &AtomicU32, previous_bytes: u64) -> (u32, u64) {
    let bytes = fs::read_dir(folder)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter_map(|f| f.metadata().ok())
        .filter(|m| m.is_file())
        .fold(0u64, |n, m| n.saturating_add(m.len()));
    (files.load(Ordering::Acquire), bytes.max(previous_bytes))
}

// WinRT exposes only a completed-file count before GetResults. Keep the unambiguous
// prefix of the spool in creation order; an unfinished file can already have bytes.
fn completed_paths(folder: &Path, count: u32) -> Result<Vec<std::path::PathBuf>, String> {
    let mut entries = Vec::new();
    for entry in fs::read_dir(folder).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let meta = entry.metadata().map_err(|e| e.to_string())?;
        if meta.is_file() {
            entries.push((meta.created().map_err(|e| e.to_string())?, entry.path()));
        }
    }
    entries.sort_unstable();
    let mut keep = (count.min(512) as usize).min(entries.len());
    if let Some(i) = entries.windows(2).take(keep).position(|w| w[0].0 == w[1].0) {
        keep = i;
    }
    Ok(entries.into_iter().take(keep).map(|(_, p)| p).collect())
}

fn read_files(paths: impl IntoIterator<Item = Result<std::path::PathBuf, String>>, root: &Path, scan: &mut WindowsScan) -> Result<(), String> {
    let order: Vec<_> = scan.files.iter().map(|(name, _)| name.clone()).collect();
    let mut remaining = 512u64 * 1024 * 1024 - scan.files.iter().map(|(_, data)| data.len() as u64).sum::<u64>();
    let mut saved: std::collections::BTreeMap<_, _> = std::mem::take(&mut scan.files).into_iter().collect();
    let result = (|| {
        for path in paths {
            let path = path?;
            // The driver can remove a completed spool file after Cancel. Its bytes are already safe.
            if !saved.is_empty()
                && path.parent().and_then(|p| p.canonicalize().ok()).as_deref() == Some(root)
                && let Some((name, data)) = path.file_name().and_then(|n| n.to_str()).and_then(|n| saved.remove_entry(n))
            {
                scan.files.push((name, data));
                continue;
            }
            let path = path.canonicalize().map_err(|e| e.to_string())?;
            if path.parent() != Some(root) {
                return Err("Windows returned a scan outside its job folder.".into());
            }
            let limit = remaining.min(128 * 1024 * 1024);
            let mut data = Vec::new();
            fs::File::open(&path).map_err(|e| e.to_string())?.take(limit + 1).read_to_end(&mut data).map_err(|e| e.to_string())?;
            if data.len() as u64 > limit {
                return Err("The scan reached the data limit.".into());
            }
            remaining -= data.len() as u64;
            scan.files.push((path.file_name().unwrap_or_default().to_string_lossy().into_owned(), data));
        }
        Ok(())
    })();
    if result.is_err() && !saved.is_empty() {
        // A partially readable list cannot supersede the original completed prefix.
        saved.extend(std::mem::take(&mut scan.files));
        scan.files = order.into_iter().filter_map(|name| saved.remove(&name).map(|data| (name, data))).collect();
    }
    result
}

impl WindowsJob {
    pub fn acquire(self, cancelled: impl Fn() -> bool, report: impl Fn(ScanEvent)) -> Result<WindowsScan, String> {
        let folder = tempfile::Builder::new().prefix("pdfcraft-scan-").tempdir().map_err(|e| e.to_string())?;
        let storage =
            StorageFolder::GetFolderFromPathAsync(&HSTRING::from(folder.path().as_os_str())).and_then(|op| op.join()).map_err(|e| e.to_string())?;
        if cancelled() {
            return Err("Scan cancelled.".into());
        }
        let root = folder.path().canonicalize().map_err(|e| e.to_string())?;
        let mut scan = WindowsScan { files: Vec::new(), pdf: self.format == ImageScannerFormat::Pdf, dpi: self.dpi, warning: None };
        let job = self.device.ScanFilesToFolderAsync(self.source, &storage).map_err(|e| e.to_string())?;
        // This callback counts completed files, not percent. Some drivers only produce one multipage file.
        let files = Arc::new(AtomicU32::new(0));
        let handler = file_counter(files.clone());
        let _ = job.SetProgress(&handler);
        report(ScanEvent::Scanning);
        let mut stopping = false;
        let mut last = (0, 0);
        let mut over_limit = false;
        let mut checked = Instant::now();
        loop {
            if job.Status().map_err(|e| e.to_string())? != AsyncStatus::Started {
                break;
            }
            if (cancelled() || over_limit) && !stopping {
                // Completion can race Cancel. Keep the folder alive until Windows has finished with it.
                let saved =
                    completed_paths(&root, files.load(Ordering::Acquire)).and_then(|paths| read_files(paths.into_iter().map(Ok), &root, &mut scan));
                scan.warning = Some(saved.err().unwrap_or_else(|| {
                    if over_limit { "The scan reached the file or data limit." } else { "Windows cancelled the scan." }.to_owned()
                }));
                let _ = job.Cancel();
                stopping = true;
            }
            if checked.elapsed() >= Duration::from_millis(250) {
                // Windows does not promise a final length for a file still being spooled.
                let now = spool_measurement(folder.path(), &files, last.1);
                over_limit |= now.0 > 512 || now.1 > 512 * 1024 * 1024;
                if now != last {
                    report(ScanEvent::WindowsTransfer { files: now.0, bytes: now.1 });
                    last = now;
                }
                checked = Instant::now();
            }
            std::thread::sleep(Duration::from_millis(60));
        }
        match job.GetResults().and_then(|r| r.ScannedFiles()).and_then(|list| Ok((list.Size()?, list))) {
            Ok((count, ordered)) => {
                report(ScanEvent::WindowsTransfer { files: count, bytes: last.1 });
                if count > 0 {
                    // Windows completed before cancellation. Replace the provisional snapshot in driver order.
                    scan.warning = None;
                    if count > 512 {
                        scan.warning = Some("The scan reached the file limit.".into());
                    }
                    let paths = (0..count.min(512))
                        .map(|i| ordered.GetAt(i).and_then(|f| f.Path()).map(|p| p.to_os_string().into()).map_err(|e| e.to_string()));
                    if let Err(error) = read_files(paths, &root, &mut scan) {
                        scan.warning = Some(error);
                    }
                }
            }
            Err(error) if !stopping => {
                let recovery =
                    completed_paths(&root, files.load(Ordering::Acquire)).and_then(|paths| read_files(paths.into_iter().map(Ok), &root, &mut scan));
                scan.warning = Some(match recovery {
                    Ok(()) => error.to_string(),
                    Err(detail) => format!("{error}. {detail}"),
                });
            }
            Err(_) => {}
        }
        if scan.files.is_empty() {
            return Err(scan.warning.unwrap_or_else(|| "Windows returned no scanned files. Check the selected source and the feeder.".into()));
        }
        Ok(scan)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn final_list_reuses_saved_bytes_and_a_partial_list_preserves_the_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let mut scan = WindowsScan { files: vec![("front.png".into(), vec![1])], pdf: false, dpi: 300.0, warning: None };
        assert!(read_files([Err("final list unavailable".into())], &root, &mut scan).is_err());
        assert_eq!(scan.files, [("front.png".to_owned(), vec![1])]);
        fs::write(root.join("back.png"), [2]).unwrap();
        read_files([Ok(root.join("back.png")), Ok(root.join("front.png"))], &root, &mut scan).unwrap();
        assert_eq!(scan.files, [("back.png".to_owned(), vec![2]), ("front.png".to_owned(), vec![1])]);
    }
    #[test]
    fn windows_callback_counts_files_while_an_incomplete_file_reports_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let count = Arc::new(AtomicU32::new(0));
        let callback = file_counter(count.clone());
        let path = dir.path().join("first.tmp");
        fs::write(&path, vec![0; 2048]).unwrap();
        assert_eq!(spool_measurement(dir.path(), &count, 0), (0, 2048));
        callback.Invoke(None, 1).unwrap();
        std::thread::sleep(Duration::from_millis(30));
        fs::write(dir.path().join("second.tmp"), vec![0; 512]).unwrap();
        assert_eq!(spool_measurement(dir.path(), &count, 2048), (1, 2560));
        let completed = completed_paths(dir.path(), count.load(Ordering::Acquire)).unwrap();
        assert_eq!(completed.as_slice(), std::slice::from_ref(&path));
        callback.Invoke(None, 0).unwrap();
        fs::remove_file(path).unwrap();
        assert_eq!(spool_measurement(dir.path(), &count, 2560), (1, 2560));
    }
}
