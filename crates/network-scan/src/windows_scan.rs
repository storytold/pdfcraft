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

fn format_for(colour: Colour, supported: impl Fn(ImageScannerFormat) -> bool) -> Option<ImageScannerFormat> {
    [
        ImageScannerFormat::Png,
        ImageScannerFormat::Jpeg,
        ImageScannerFormat::Tiff,
        ImageScannerFormat::Pdf,
        ImageScannerFormat::DeviceIndependentBitmap,
    ]
    .into_iter()
    .find(|&f| (colour != Colour::Mono || f != ImageScannerFormat::Jpeg) && supported(f))
}

fn set_format_and_colour(cfg: &IImageScannerSourceConfiguration, colour: Colour) -> Option<ImageScannerFormat> {
    format_for(colour, |fmt| {
        cfg.IsFormatSupported(fmt).unwrap_or(false)
            && cfg.SetFormat(fmt).is_ok()
            && cfg.IsColorModeSupported(color(colour)).unwrap_or(false)
            && cfg.SetColorMode(color(colour)).is_ok()
    })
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
        Self::open_until(id, name, || false)
    }

    pub fn open_until(id: &str, name: &str, cancelled: impl Fn() -> bool) -> Result<(Self, Capabilities), String> {
        let op = ImageScanner::FromIdAsync(&HSTRING::from(id)).map_err(|e| e.to_string())?;
        let deadline = Instant::now() + Duration::from_secs(10);
        while op.Status().map_err(|e| e.to_string())? == AsyncStatus::Started {
            if cancelled() || Instant::now() >= deadline {
                let _ = op.Cancel();
                return Err("Windows timed out opening the selected scanner.".into());
            }
            std::thread::sleep(Duration::from_millis(40));
        }
        let device = op.GetResults().map_err(|e| e.to_string())?;
        let scanner = Self { device };
        let mut caps = Capabilities { model: name.to_owned(), version: String::new(), profiles: Vec::new() };
        for mode in [Source::Glass, Source::Feeder, Source::Duplex] {
            if cancelled() {
                break;
            }
            if let Ok(profiles) = scanner.profiles(mode, &cancelled) {
                caps.profiles.extend(profiles);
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

    fn profiles(&self, mode: Source, cancelled: &impl Fn() -> bool) -> windows::core::Result<Vec<Profile>> {
        let source = if mode == Source::Glass { ImageScannerScanSource::Flatbed } else { ImageScannerScanSource::Feeder };
        if !self.device.IsScanSourceSupported(source)? || (mode == Source::Duplex && !self.device.FeederConfiguration()?.CanScanDuplex()?) {
            return Ok(Vec::new());
        }
        if mode != Source::Glass {
            let feeder = self.device.FeederConfiguration()?;
            if feeder.CanScanDuplex()? && feeder.Duplex()? != (mode == Source::Duplex) {
                feeder.SetDuplex(mode == Source::Duplex)?;
                let result = self.source_profiles(mode, cancelled);
                feeder.SetDuplex(mode != Source::Duplex)?;
                return result;
            }
        }
        self.source_profiles(mode, cancelled)
    }

    fn source_profiles(&self, mode: Source, cancelled: &impl Fn() -> bool) -> windows::core::Result<Vec<Profile>> {
        let cfg = self.config(mode)?;
        let low = cfg.MinResolution()?;
        let high = cfg.MaxResolution()?;
        let min_dpi = low.DpiX.max(low.DpiY).ceil() as u32;
        let max_dpi = high.DpiX.min(high.DpiY).floor() as u32;
        let desired = cfg.DesiredResolution()?;
        let mut candidates = vec![min_dpi, 75, 100, 150, 200, 300, 400, 450, 600, 1200, max_dpi];
        for dpi in [Ok(desired), cfg.ActualResolution(), cfg.OpticalResolution()].into_iter().flatten() {
            candidates.extend([dpi.DpiX.round() as u32, dpi.DpiY.round() as u32]);
        }
        candidates.retain(|&dpi| dpi > 0 && dpi >= min_dpi && dpi <= max_dpi);
        candidates.sort_unstable();
        candidates.dedup();
        let min = extent(cfg.MinScanArea()?);
        let max = extent(cfg.MaxScanArea()?);
        let mut profiles = Vec::new();
        if max.0 == 0 || max.1 == 0 {
            return Ok(profiles);
        }
        let original_format = cfg.Format()?;
        let original_colour = cfg.ColorMode()?;
        for colour in [Colour::Colour, Colour::Gray, Colour::Mono] {
            if set_format_and_colour(&cfg, colour).is_none() {
                continue;
            }
            let resolutions = confirmed_resolutions(candidates.iter().copied().take_while(|_| !cancelled()), |dpi| {
                cfg.SetDesiredResolution(ImageScannerResolution { DpiX: dpi as f32, DpiY: dpi as f32 }).and_then(|()| cfg.ActualResolution()).ok()
            });
            if !resolutions.is_empty() {
                profiles.push(Profile { mode, min, max, colours: vec![colour], resolutions: resolutions.into() });
            }
        }
        cfg.SetFormat(original_format)?;
        cfg.SetColorMode(original_colour)?;
        cfg.SetDesiredResolution(desired)?;
        Ok(profiles)
    }

    fn configure(&self, s: Settings) -> Result<(ImageScannerScanSource, ImageScannerFormat, f64), String> {
        let cfg = self.config(s.source).map_err(|e| e.to_string())?;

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
            let fmt = set_format_and_colour(&cfg, s.colour).ok_or_else(|| {
                windows::core::Error::new(
                    windows::core::HRESULT(0x80070057u32 as i32),
                    "No compatible Windows scan format for the selected colour mode.",
                )
            })?;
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
        if !matches_dpi(actual, s.dpi) {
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

fn confirmed_resolutions(candidates: impl Iterator<Item = u32>, set: impl Fn(u32) -> Option<ImageScannerResolution>) -> Vec<u32> {
    let mut values = std::collections::BTreeSet::new();
    for dpi in candidates {
        let Some(actual) = set(dpi) else { continue };
        let delivered = actual.DpiX.round() as u32;
        if delivered > 0
            && matches_dpi(actual, delivered)
            && !values.contains(&delivered)
            && (delivered == dpi || set(delivered).is_some_and(|v| matches_dpi(v, delivered)))
        {
            values.insert(delivered);
        }
    }
    values.into_iter().collect()
}

fn matches_dpi(actual: ImageScannerResolution, dpi: u32) -> bool {
    (actual.DpiX - dpi as f32).abs() <= 0.5 && (actual.DpiY - dpi as f32).abs() <= 0.5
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
    if result.is_err() && !order.is_empty() {
        // A partially readable list cannot supersede the original completed prefix.
        for (name, data) in std::mem::take(&mut scan.files) {
            saved.entry(name).or_insert(data);
        }
        scan.files = order.into_iter().filter_map(|name| saved.remove(&name).map(|data| (name, data))).collect();
    }
    result
}

impl WindowsScan {
    fn warn(&mut self, message: &str) {
        if let Some(warning) = &mut self.warning {
            warning.push(' ');
            warning.push_str(message);
        } else {
            self.warning = Some(message.to_owned());
        }
    }

    fn all_files_arrived(&self, names: &[String]) -> bool {
        let mut pending: std::collections::BTreeSet<_> = names.iter().collect();
        self.files.len() == names.len() && self.files.iter().all(|(name, _)| pending.remove(name))
    }

    fn finish(self) -> Result<Self, String> {
        if self.files.is_empty() {
            Err(self.warning.unwrap_or_else(|| "Windows returned no scanned files. Check the selected source and the feeder.".into()))
        } else {
            Ok(self)
        }
    }
}

fn wait_for_stop(deadline: Instant, mut status: impl FnMut() -> windows::core::Result<AsyncStatus>) -> Option<AsyncStatus> {
    loop {
        if let Ok(state) = status()
            && state != AsyncStatus::Started
        {
            return Some(state);
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return None;
        }
        std::thread::sleep(remaining.min(Duration::from_millis(60)));
    }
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

        let mut arrived_before_cancel = None;
        let mut last = (0, 0);
        let mut over_limit = false;
        let mut checked = Instant::now();
        let status = loop {
            let status = job.Status().map_err(|e| e.to_string())?;
            if status != AsyncStatus::Started {
                break status;
            }
            if cancelled() || over_limit {
                let completed = files.load(Ordering::Acquire);
                let saved = completed_paths(&root, completed).and_then(|paths| read_files(paths.into_iter().map(Ok), &root, &mut scan));
                scan.warn(if over_limit { "The scan reached the file or data limit." } else { "Scan cancelled." });
                if let Err(e) = saved {
                    scan.warn(&e);
                } else if !over_limit && completed > 0 {
                    // Equal creation timestamps can make the provisional order ambiguous.
                    // The final list supplies that order; retain the filenames for comparison.
                    arrived_before_cancel = fs::read_dir(&root)
                        .ok()
                        .and_then(|entries| entries.map(|entry| entry.ok()?.file_name().into_string().ok()).collect::<Option<Vec<_>>>())
                        .filter(|names| names.len() == completed as usize);
                }
                if let Err(e) = job.Cancel() {
                    arrived_before_cancel = None;
                    scan.warn(&format!("Windows could not cancel the job: {e}"));
                }
                if let Some(status) = wait_for_stop(Instant::now() + Duration::from_secs(3), || job.Status()) {
                    break status;
                }
                scan.warn("Windows did not confirm that the scanner stopped in time.");
                // The driver may still be writing. Let completion release the spool even
                // though the caller can already open the saved pages.
                let pending = Arc::new(std::sync::Mutex::new(Some(folder)));
                let cleanup = pending.clone();
                let handler = windows_future::AsyncOperationWithProgressCompletedHandler::new(move |_, _| {
                    cleanup.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
                    Ok(())
                });
                if job.SetCompleted(&handler).is_err()
                    && let Some(dir) = pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take()
                {
                    scan.warn(&format!("Windows could not schedule cleanup of the active scan folder: {}", dir.keep().display()));
                }
                return scan.finish();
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
        };
        match job.GetResults().and_then(|r| r.ScannedFiles()).and_then(|list| Ok((list.Size()?, list))) {
            Ok((count, ordered)) => {
                report(ScanEvent::WindowsTransfer { files: count, bytes: last.1 });
                if count > 0 {
                    if count > 512 {
                        scan.warn("The scan reached the file limit.");
                    }
                    let paths = (0..count.min(512))
                        .map(|i| ordered.GetAt(i).and_then(|f| f.Path()).map(|p| p.to_os_string().into()).map_err(|e| e.to_string()));
                    if let Err(error) = read_files(paths, &root, &mut scan) {
                        scan.warn(&error);
                    } else if count <= 512
                        && status == AsyncStatus::Completed
                        && arrived_before_cancel.as_ref().is_some_and(|names| scan.all_files_arrived(names))
                    {
                        // The complete driver list contains only files already delivered before Cancel.
                        scan.warning = None;
                    }
                }
            }
            Err(error) if scan.warning.is_none() => {
                let recovery =
                    completed_paths(&root, files.load(Ordering::Acquire)).and_then(|paths| read_files(paths.into_iter().map(Ok), &root, &mut scan));
                scan.warning = Some(match recovery {
                    Ok(()) => error.to_string(),
                    Err(detail) => format!("{error}. {detail}"),
                });
            }
            Err(_) => {}
        }
        scan.finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_driver_that_ignores_cancel_cannot_keep_the_result_waiting() {
        let deadline = Instant::now();
        assert_eq!(wait_for_stop(deadline, || Ok(AsyncStatus::Started)), None);
        assert_eq!(wait_for_stop(deadline, || Ok(AsyncStatus::Completed)), Some(AsyncStatus::Completed));
    }
    #[test]
    fn resolution_choices_follow_what_the_driver_delivers_on_both_axes() {
        let offered = confirmed_resolutions([200, 300, 400, 500].into_iter(), |dpi| {
            let (x, y) = match dpi {
                200 | 150 => (150., 150.),
                300 => (300., 300.),
                400 | 450 => (450., 450.),
                _ => (600., 300.),
            };
            Some(ImageScannerResolution { DpiX: x, DpiY: y })
        });
        assert_eq!(offered, [150, 300, 450]);
    }
    #[test]
    fn monochrome_uses_a_lossless_format_when_jpeg_is_also_available() {
        let supported = |f| f == ImageScannerFormat::Jpeg || f == ImageScannerFormat::Tiff;
        assert_eq!(format_for(Colour::Mono, supported), Some(ImageScannerFormat::Tiff));
        assert_eq!(format_for(Colour::Gray, supported), Some(ImageScannerFormat::Jpeg));
        assert_eq!(format_for(Colour::Mono, |f| f == ImageScannerFormat::Jpeg), None);
    }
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
        assert!(scan.all_files_arrived(&["front.png".into(), "back.png".into()]));
        assert!(!scan.all_files_arrived(&["front.png".into()]));
        fs::write(root.join("front.png"), [9]).unwrap();
        let failed = [Ok(root.join("front.png")), Ok(root.join("back.png")), Ok(root.join("front.png")), Err("last file unavailable".into())];
        assert!(read_files(failed, &root, &mut scan).is_err());
        assert_eq!(scan.files, [("back.png".to_owned(), vec![2]), ("front.png".to_owned(), vec![1])]);
    }
    #[test]
    fn windows_callback_counts_files_while_an_incomplete_file_reports_bytes() {
        use std::os::windows::fs::FileTimesExt;

        let dir = tempfile::tempdir().unwrap();
        let count = Arc::new(AtomicU32::new(0));
        let callback = file_counter(count.clone());
        let path = dir.path().join("first.tmp");
        fs::write(&path, vec![0; 2048]).unwrap();
        assert_eq!(spool_measurement(dir.path(), &count, 0), (0, 2048));
        callback.Invoke(None, 1).unwrap();
        let second = dir.path().join("second.tmp");
        fs::write(&second, vec![0; 512]).unwrap();
        assert_eq!(spool_measurement(dir.path(), &count, 2048), (1, 2560));
        let created = fs::metadata(&second).unwrap().created().unwrap();
        let set_first_created = |time| {
            fs::File::options().write(true).open(&path).unwrap().set_times(fs::FileTimes::new().set_created(time)).unwrap();
        };
        set_first_created(created);
        assert!(completed_paths(dir.path(), count.load(Ordering::Acquire)).unwrap().is_empty());
        set_first_created(created - Duration::from_secs(60));
        let completed = completed_paths(dir.path(), count.load(Ordering::Acquire)).unwrap();
        assert_eq!(completed.as_slice(), std::slice::from_ref(&path));
        callback.Invoke(None, 0).unwrap();
        fs::remove_file(path).unwrap();
        assert_eq!(spool_measurement(dir.path(), &count, 2560), (1, 2560));
    }
}
