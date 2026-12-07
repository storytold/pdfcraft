use std::io::Read;
use std::net::IpAddr;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{DefaultConnector, NextTimeout};
use ureq::{Agent, config::Config, http::Uri};
use url::Url;

use crate::{Capabilities, Settings, Source};

const XML_LIMIT: u64 = 2 * 1024 * 1024;
const PDF_LIMIT: u64 = 128 * 1024 * 1024;
const JOB_LIMIT: u64 = 512 * 1024 * 1024;
const MAX_DOCUMENTS: usize = 512;

#[derive(Debug)]
struct LanResolver;

impl Resolver for LanResolver {
    fn resolve(&self, uri: &Uri, config: &Config, timeout: NextTimeout) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let mut addresses = self.empty();
        for addr in DefaultResolver::default().resolve(uri, config, timeout)?.iter() {
            let local = match addr.ip().to_canonical() {
                IpAddr::V4(ip) => ip.is_private() || ip.is_link_local() || ip.is_loopback(),
                IpAddr::V6(ip) => ip.is_unique_local() || ip.is_unicast_link_local() || ip.is_loopback(),
            };
            if local {
                addresses.push(*addr);
            }
        }
        if addresses.is_empty() { Err(ureq::Error::HostNotFound) } else { Ok(addresses) }
    }
}

pub type InspectPdf = fn(Vec<u8>) -> Result<(Vec<u8>, usize), String>;

#[derive(Clone, Debug)]
pub struct Scanner {
    base: Url,
    agent: Agent,
    inspect_pdf: Option<InspectPdf>,
}

struct JobLocation {
    service: Url,
    endpoint: Url,
    reported: Url,
}

fn resolve_job_uri(service: &Url, uri: &str) -> Result<Url, url::ParseError> {
    if uri.contains(['/', ':']) { service.join(uri) } else { service.join("ScanJobs/")?.join(uri) }
}

/// A feeder can jam after delivering documents. Keep the complete transfers and explain how the job ended.
#[derive(Debug, Default)]
pub struct Acquisition {
    pub documents: Vec<Vec<u8>>,
    pub warning: Option<String>,
}

/// Each measurement names its unit. A network transfer may contain a multi-page PDF.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScanEvent {
    Scanning,
    ImagesScanned(u32),
    Receiving {
        transfer: usize,
        bytes: u64,
        length: Option<u64>,
    },
    Received(usize),
    WindowsTransfer {
        files: u32,
        bytes: u64,
    },
    #[cfg(target_os = "linux")]
    SanePage {
        page: usize,
        percent: Option<u8>,
    },
    PreparingPdf,
}

impl Scanner {
    /// Validate and normalize the service address without opening files or contacting the device.
    pub fn parse_address(address: &str) -> Result<Url, String> {
        let input = address.trim();
        if input.is_empty() || input.len() > 512 {
            return Err("Enter the scanner's local network address.".into());
        }
        let value = if input.parse::<std::net::Ipv6Addr>().is_ok() {
            format!("http://[{input}]")
        } else if input.contains("://") {
            input.to_owned()
        } else {
            format!("http://{input}")
        };
        let mut base = Url::parse(&value).map_err(|_| "Invalid scanner address.")?;
        if !matches!(base.scheme(), "http" | "https")
            || base.host().is_none()
            || !base.username().is_empty()
            || base.password().is_some()
            || base.query().is_some()
            || base.fragment().is_some()
        {
            return Err("Use a local HTTP or HTTPS scanner address without credentials, a query or a fragment.".into());
        }
        let path = base.path().trim_end_matches('/');
        let service = if path.is_empty() { "/eSCL/".into() } else { format!("{path}/") };
        base.set_path(&service);
        Ok(base)
    }

    pub fn new(address: &str) -> Result<Self, String> {
        let base = Self::parse_address(address)?;
        let mut config = Agent::config_builder();
        if base.scheme() == "https"
            && let Some(path) = std::env::var_os("PDFCRAFT_SCANNER_CA_PEM")
        {
            let pem = std::fs::read(path).map_err(|e| format!("Cannot read PDFCRAFT_SCANNER_CA_PEM: {e}"))?;
            let cert = ureq::tls::Certificate::from_pem(&pem).map_err(|e| format!("Invalid scanner CA certificate: {e}"))?;
            config = config.tls_config(ureq::tls::TlsConfig::builder().root_certs(ureq::tls::RootCerts::Specific(vec![cert].into())).build());
        }
        let config = config
            .proxy(None)
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(5)))
            .timeout_resolve(Some(Duration::from_secs(5)))
            .timeout_global(Some(Duration::from_secs(60)))
            .build();
        Ok(Self { base, inspect_pdf: None, agent: Agent::with_parts(config, DefaultConnector::default(), LanResolver) })
    }

    fn endpoint(&self, path: &str) -> Result<Url, String> {
        self.base.join(path).map_err(|e| e.to_string())
    }

    fn xml(&self, path: &str) -> Result<String, String> {
        self.xml_with_timeout(path, Duration::from_secs(60))
    }

    fn xml_with_timeout(&self, path: &str, timeout: Duration) -> Result<String, String> {
        let mut response = self
            .agent
            .get(self.endpoint(path)?.as_str())
            .config()
            .timeout_global(Some(timeout))
            .build()
            .call()
            .map_err(|e| format!("Cannot reach the scanner: {e}"))?;
        if response.status() != 200 {
            return Err(format!("The scanner returned HTTP {} for {path}.", response.status()));
        }
        let bytes = response.body_mut().with_config().limit(XML_LIMIT).read_to_vec().map_err(|e| e.to_string())?;
        String::from_utf8(bytes).map_err(|_| "The scanner returned invalid XML text.".into())
    }

    /// Inspect each delivered document before counting it as complete.
    pub fn with_pdf_inspector(mut self, inspect: InspectPdf) -> Self {
        self.inspect_pdf = Some(inspect);
        self
    }

    pub fn capabilities(&self) -> Result<Capabilities, String> {
        self.capabilities_with_timeout(Duration::from_secs(60))
    }

    pub fn capabilities_with_timeout(&self, timeout: Duration) -> Result<Capabilities, String> {
        Capabilities::parse(&self.xml_with_timeout("ScannerCapabilities", timeout)?)
    }

    fn job_location(&self, location: &str) -> Result<JobLocation, String> {
        let mut jobs = self.endpoint("ScanJobs/")?;
        if location.trim().is_empty() {
            return Err("The scanner returned an empty job location.".into());
        }
        let url = resolve_job_uri(&self.base, location).map_err(|e| e.to_string())?;
        let suffix = url.path().strip_prefix(jobs.path()).unwrap_or_default();
        if !matches!(url.scheme(), "http" | "https")
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
            || url.query().is_some()
            || suffix.is_empty()
            || !suffix.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b':'))
        {
            return Err("The scanner returned a job location outside its scan service.".into());
        }
        // Only the validated identifier is used, even if the device reported a different hostname.
        jobs.path_segments_mut().map_err(|_| "Invalid scan service.")?.pop_if_empty().push(suffix);
        Ok(JobLocation { service: self.base.clone(), endpoint: jobs, reported: url })
    }

    /// Never retry creation: a timed out POST might already be feeding the first sheet.
    pub fn acquire(
        &self,
        caps: &Capabilities,
        settings: Settings,
        cancelled: impl Fn() -> bool + Sync,
        progress: impl Fn(usize),
    ) -> Result<Acquisition, String> {
        self.acquire_inner(
            caps,
            settings,
            &cancelled,
            &|event| {
                if let ScanEvent::Received(count) = event {
                    progress(count);
                }
            },
            None,
        )
    }

    pub fn acquire_with_progress(
        &self,
        caps: &Capabilities,
        settings: Settings,
        cancelled: impl Fn() -> bool + Sync,
        progress: impl Fn(ScanEvent) + Sync,
    ) -> Result<Acquisition, String> {
        self.acquire_inner(caps, settings, &cancelled, &progress, Some(&|n| progress(ScanEvent::ImagesScanned(n))))
    }

    fn acquire_inner(
        &self,
        caps: &Capabilities,
        settings: Settings,
        cancelled: &(impl Fn() -> bool + Sync),
        progress: &impl Fn(ScanEvent),
        image_count: Option<&(dyn Fn(u32) + Sync)>,
    ) -> Result<Acquisition, String> {
        let ticket = caps.ticket(settings)?;
        if cancelled() {
            return Err("Scan cancelled.".into());
        }
        let transfer = Self {
            base: self.base.clone(),
            inspect_pdf: self.inspect_pdf,
            agent: Agent::with_parts(self.agent.config().clone(), DefaultConnector::default(), LanResolver),
        };
        let feeder = settings.source != Source::Glass;
        let job = std::thread::scope(|scope| {
            let (finished, stop) = mpsc::channel::<()>();
            let interrupt = transfer.agent.clone();
            scope.spawn(move || {
                while stop.recv_timeout(Duration::from_millis(50)) == Err(RecvTimeoutError::Timeout) {
                    if cancelled() {
                        interrupt.shutdown();
                        break;
                    }
                }
            });
            let result = transfer.create_job(&ticket, feeder);
            drop(finished);
            result
        });
        let job = match job {
            Ok(job) => job,
            Err(_) if cancelled() => return Err("Scan cancelled before job creation could be confirmed. Check the scanner before retrying.".into()),
            Err(error) => return Err(error),
        };
        if cancelled() {
            return Err(if self.release(&job.endpoint) {
                "Scan cancelled.".into()
            } else {
                "Scan cancelled. Could not confirm the job was released. Check the scanner before retrying.".into()
            });
        }
        progress(ScanEvent::Scanning);
        let mut output = Acquisition::default();
        let released = std::sync::OnceLock::new();
        let release = || *released.get_or_init(|| self.release(&job.endpoint));
        let faulty = std::sync::atomic::AtomicBool::new(false);
        let accepting_status = std::sync::atomic::AtomicBool::new(true);
        let (result, cleanup) = std::thread::scope(|scope| {
            let (finished, stop) = mpsc::channel::<()>();
            let (current, stopped) = (&job, &cancelled);
            let interrupt = transfer.agent.clone();
            let monitor = scope.spawn(move || {
                while matches!(stop.recv_timeout(Duration::from_millis(100)), Err(RecvTimeoutError::Timeout)) {
                    if stopped() {
                        interrupt.shutdown();
                        return Some(release());
                    }
                }
                None
            });
            // Query only our job while a scanner buffers pages. A slow status endpoint must
            // never occupy the cancellation monitor or prevent it from releasing the feeder.
            let (status_done, status_stop) = mpsc::channel::<()>();
            let status_interrupt = transfer.agent.clone();
            let fault = &faulty;
            let active = &accepting_status;
            let status_worker = image_count.map(|report| {
                scope.spawn(move || {
                    let mut last = 0;
                    while matches!(status_stop.recv_timeout(Duration::from_millis(850)), Err(RecvTimeoutError::Timeout)) && !stopped() {
                        if let Ok(xml) = self.xml_with_timeout("ScannerStatus", Duration::from_millis(1200)) {
                            let state = read_status(&xml, Some(current), feeder);
                            if let Some(message) = state.problem {
                                if !active.swap(false, std::sync::atomic::Ordering::AcqRel) {
                                    break;
                                }
                                fault.store(true, std::sync::atomic::Ordering::Release);
                                status_interrupt.shutdown();
                                return Some((message, release()));
                            }
                            if let Some(n) = state.images
                                && n > last
                            {
                                last = n;
                                report(n);
                            }
                        }
                    }
                    None
                })
            });
            let mut limits = TransferLimits::default();
            if feeder && caps.model.split(|c: char| c.is_whitespace() || c == ',').any(|word| word.eq_ignore_ascii_case("MFC-L2710DW")) {
                limits.inter_document = Duration::from_secs(1);
            }
            let stopped = || cancelled() || faulty.load(std::sync::atomic::Ordering::Acquire);
            let result = transfer.receive_with_limits(&job, feeder, &mut output, &stopped, progress, limits);
            accepting_status.store(false, std::sync::atomic::Ordering::Release);
            drop(status_done);
            drop(finished);
            let fault = status_worker.and_then(|w| w.join().ok()).flatten();
            let cleanup = monitor.join().expect("cancellation monitor panicked");
            match fault {
                Some((message, released)) => (Err(message), Some(released)),
                None => (result, cleanup),
            }
        });
        let result = if cancelled() { Err("Scan cancelled.".into()) } else { result };
        if let Err(message) = result {
            let detail = if cleanup.unwrap_or_else(release) {
                message
            } else {
                format!("{message} Could not confirm the job was released. Check the scanner before starting another job.")
            };
            if output.documents.is_empty() {
                return Err(detail);
            }
            output.warning = Some(detail);
        }
        Ok(output)
    }

    fn create_job(&self, ticket: &str, feeder: bool) -> Result<JobLocation, String> {
        let res = self
            .agent
            .post(self.endpoint("ScanJobs")?.as_str())
            .header("Content-Type", "text/xml; charset=utf-8")
            .send(ticket.as_bytes())
            .map_err(|e| format!("Could not confirm job creation: {e}. Check the scanner before retrying."))?;
        if res.status() != 201 {
            return Err(self.explain(res.status().as_u16(), None, feeder));
        }
        let location =
            res.headers().get("Location").and_then(|v| v.to_str().ok()).ok_or("The scanner accepted the job without returning its location.")?;
        self.job_location(location)
    }

    fn release(&self, job: &Url) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        for attempt in 0..2 {
            if attempt > 0 {
                std::thread::sleep(Duration::from_millis(150));
            }
            let timeout = deadline.saturating_duration_since(Instant::now()).min(Duration::from_secs(2));
            if !timeout.is_zero()
                && self
                    .agent
                    .delete(job.as_str())
                    .config()
                    .timeout_global(Some(timeout))
                    .build()
                    .call()
                    .is_ok_and(|r| r.status().is_success() || matches!(r.status().as_u16(), 404 | 410))
            {
                return true;
            }
        }
        false
    }

    fn receive_with_limits(
        &self,
        job: &JobLocation,
        feeder: bool,
        output: &mut Acquisition,
        cancelled: &impl Fn() -> bool,
        progress: &impl Fn(ScanEvent),
        limits: TransferLimits,
    ) -> Result<(), String> {
        let next = format!("{}/NextDocument", job.endpoint.as_str());
        let mut received_bytes = 0u64;
        let mut stored_bytes = 0u64;
        let mut verified_pages = 0usize;
        let mut retry_until = None::<Instant>;

        loop {
            if cancelled() {
                return Err("Scan cancelled.".into());
            }
            let timeout = retry_until.map_or(limits.headers, |end| end.saturating_duration_since(Instant::now()));
            if timeout.is_zero() {
                return Err("The scanner did not finish the active transfer in time.".into());
            }
            let request = self
                .agent
                .get(&next)
                .header("Accept-Encoding", "identity")
                .config()
                .timeout_global(None)
                .timeout_connect(Some(timeout.min(Duration::from_secs(5))))
                .timeout_resolve(Some(timeout.min(Duration::from_secs(5))))
                .timeout_send_request(Some(timeout))
                .timeout_recv_response(Some(timeout))
                .timeout_recv_body(Some(limits.body))
                .build();
            let response = if let Some(end) = retry_until {
                std::thread::scope(|scope| {
                    let (done, finished) = mpsc::channel::<()>();
                    scope.spawn(move || {
                        if finished.recv_timeout(end.saturating_duration_since(Instant::now())) == Err(RecvTimeoutError::Timeout) {
                            self.agent.clone().shutdown();
                        }
                    });
                    let response = request.call();
                    drop(done);
                    response
                })
            } else {
                request.call()
            };
            if retry_until.is_some_and(|end| Instant::now() >= end) {
                return Err("The scanner did not finish the active transfer in time.".into());
            }
            let mut res = match response {
                Ok(response) => response,
                Err(ureq::Error::Timeout(_)) if !cancelled() => {
                    let state = self.job_status(job, feeder);
                    if let Some(error) = state.problem {
                        return Err(error);
                    }
                    if state.completed && !output.documents.is_empty() {
                        if verified_pages > 0 && state.images.is_some_and(|n| n as usize == verified_pages) {
                            return Ok(());
                        }
                        return Err("The scanner finished, but the last document request timed out. Verify the received pages.".into());
                    }
                    if !state.processing {
                        return Err("The scanner timed out waiting for a document.".into());
                    }
                    retry_until.get_or_insert_with(|| Instant::now() + limits.retry);
                    continue;
                }
                Err(e) => return Err(format!("The scanner transfer stopped: {e}")),
            };
            if cancelled() {
                return Err("Scan cancelled.".into());
            }
            match res.status().as_u16() {
                200 => {
                    if output.documents.len() >= MAX_DOCUMENTS {
                        return Err("The scan reached the document limit.".into());
                    }
                    let limit = limits.pdf_bytes.min(limits.job_bytes - received_bytes);
                    // The header measures wire bytes; the reader may yield decoded bytes.
                    let identity = res.headers().get("Content-Encoding").is_none_or(|v| v.as_bytes().eq_ignore_ascii_case(b"identity"));
                    let close_delimited = !res.headers().contains_key("Content-Length") && !res.headers().contains_key("Transfer-Encoding");
                    let body = res.body_mut();
                    let length = body.content_length().filter(|n| *n > 0 && identity);
                    let mut reader = body.with_config().limit(limit + 1).reader();
                    let mut buffer = [0; 32 * 1024];
                    let mut pdf = Vec::new();
                    loop {
                        if cancelled() {
                            return Err("Scan cancelled.".into());
                        }
                        let n = reader.read(&mut buffer).map_err(|e| format!("Could not read the scanned PDF: {e}"))?;
                        if n == 0 {
                            break;
                        }
                        if pdf.len() as u64 + n as u64 > limit {
                            return Err("The scanned PDF exceeds the transfer size limit.".into());
                        }
                        pdf.extend_from_slice(&buffer[..n]);
                        progress(ScanEvent::Receiving { transfer: output.documents.len() + 1, bytes: pdf.len() as u64, length });
                    }
                    // Cancellation may close an unknown-length response while read() is
                    // blocked. That EOF does not confirm the current PDF was complete.
                    if cancelled() {
                        return Err("Scan cancelled.".into());
                    }
                    if !pdf.starts_with(b"%PDF-") {
                        return Err("The scanner returned a document that is not a PDF.".into());
                    }
                    if close_delimited && !pdf.trim_ascii_end().ends_with(b"%%EOF") {
                        return Err("The scanner closed the connection before delivering a complete PDF.".into());
                    }
                    received_bytes += pdf.len() as u64;
                    if let Some(inspect) = self.inspect_pdf {
                        let (checked, pages) = inspect(pdf)?;
                        pdf = checked;
                        verified_pages = verified_pages.saturating_add(pages);
                    }
                    if pdf.len() as u64 > limits.job_bytes - stored_bytes {
                        return Err("The inspected PDF exceeds the remaining job size limit.".into());
                    }
                    stored_bytes += pdf.len() as u64;
                    output.documents.push(pdf);
                    progress(ScanEvent::Received(output.documents.len()));
                    let ready = Instant::now() + limits.inter_document;
                    while Instant::now() < ready {
                        if cancelled() {
                            return Err("Scan cancelled.".into());
                        }
                        std::thread::sleep(ready.saturating_duration_since(Instant::now()).min(Duration::from_millis(50)));
                    }
                    retry_until = None;
                }
                status @ (404 | 410 | 503) => {
                    let state = self.job_status(job, feeder);
                    if let Some(error) = state.problem {
                        return Err(error);
                    }
                    let have_pages = !output.documents.is_empty();
                    if have_pages && (state.completed || (!feeder && status == 404 && !state.processing)) {
                        if state.completed
                            && verified_pages > 0
                            && let Some(count) = state.images
                            && count as usize != verified_pages
                        {
                            return Err(format!(
                                "The scanner reported {count} scanned images, but the received PDFs contain {verified_pages} pages."
                            ));
                        }
                        return Ok(());
                    }
                    if state.empty && output.documents.is_empty() && !state.processing {
                        return Err("The document feeder is empty.".into());
                    }
                    if !state.completed && (status == 503 || status == 410 || (feeder && status == 404 && (state.processing || have_pages))) {
                        let now = Instant::now();
                        let end = *retry_until.get_or_insert_with(|| now + limits.retry);
                        let delay = res
                            .headers()
                            .get("Retry-After")
                            .filter(|_| status == 503)
                            .and_then(|v| retry_after(v.to_str().ok()?))
                            .unwrap_or(Duration::from_millis(350));
                        let ready = now + delay.min(end.saturating_duration_since(now));
                        while Instant::now() < ready {
                            if cancelled() {
                                return Err("Scan cancelled.".into());
                            }
                            std::thread::sleep(ready.saturating_duration_since(Instant::now()).min(Duration::from_millis(50)));
                        }
                        continue;
                    }
                    return Err(if output.documents.is_empty() && (status == 404 || status == 410 || state.completed) {
                        "The scanner delivered no pages. Check the source and the feeder.".into()
                    } else {
                        format!("The scanner stopped the transfer (HTTP {status}).")
                    });
                }
                status => return Err(self.explain(status, Some(job), feeder)),
            }
        }
    }

    fn job_status(&self, job: &JobLocation, feeder: bool) -> State {
        self.xml_with_timeout("ScannerStatus", Duration::from_secs(2)).ok().map(|xml| read_status(&xml, Some(job), feeder)).unwrap_or_default()
    }

    fn explain(&self, status: u16, job: Option<&JobLocation>, feeder: bool) -> String {
        if let Ok(xml) = self.xml("ScannerStatus") {
            let state = read_status(&xml, job, feeder);
            if let Some(reason) = state.problem {
                return reason;
            }
            if state.empty {
                return "The document feeder is empty.".into();
            }
        }
        match status {
            409 | 503 => format!("The scanner is busy or needs attention (HTTP {status})."),
            _ => format!("The scanner rejected the request (HTTP {status})."),
        }
    }
}

fn retry_after(header: &str) -> Option<Duration> {
    let value = header.trim();
    if !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) {
        return Some(Duration::from_secs(value.parse().unwrap_or(u64::MAX)));
    }
    let date = ["%a, %d %b %Y %T GMT", "%A, %d-%b-%y %T GMT", "%a %b %e %T %Y"]
        .into_iter()
        .find_map(|format| chrono::NaiveDateTime::parse_from_str(value, format).ok())?
        .and_utc();
    let now = chrono::DateTime::<chrono::Utc>::from(std::time::SystemTime::now());
    Some((date - now).to_std().unwrap_or_default())
}

struct TransferLimits {
    inter_document: Duration,
    headers: Duration,
    body: Duration,
    retry: Duration,
    pdf_bytes: u64,
    job_bytes: u64,
}

impl Default for TransferLimits {
    fn default() -> Self {
        Self {
            inter_document: Duration::ZERO,
            headers: Duration::from_secs(300),
            body: Duration::from_secs(300),
            retry: Duration::from_secs(40),
            pdf_bytes: PDF_LIMIT,
            job_bytes: JOB_LIMIT,
        }
    }
}

#[derive(Default)]
struct State {
    images: Option<u32>,
    empty: bool,
    completed: bool,
    processing: bool,
    problem: Option<String>,
}

fn read_status(xml: &str, job: Option<&JobLocation>, feeder: bool) -> State {
    let Ok(doc) = roxmltree::Document::parse(xml) else { return State::default() };
    let nodes = doc.root_element().descendants();
    let adf = nodes.clone().find(|n| n.tag_name().name() == "AdfState").and_then(|n| n.text()).unwrap_or("");
    let mut state = State { empty: feeder && adf == "ScannerAdfEmpty", ..State::default() };
    if feeder
        && (adf.contains("Jam")
            || adf.contains("DoorOpen")
            || adf.contains("CoverOpen")
            || matches!(
                adf,
                "ScannerAdfHatchOpen"
                    | "ScannerAdfMispick"
                    | "ScannerAdfMultipickDetected"
                    | "ScannerAdfDuplexPageTooShort"
                    | "ScannerAdfDuplexPageTooLong"
                    | "ScannerAdfInputTrayFailed"
                    | "ScannerAdfInputTrayOverloaded"
            ))
    {
        state.problem = Some(format!("The feeder needs attention ({adf})."));
    }
    if let Some(job) = job {
        for info in nodes.filter(|n| n.tag_name().name() == "JobInfo") {
            let value = |name: &str| info.children().find(|n| n.tag_name().name() == name).and_then(|n| n.text());
            if !value("JobUri").is_some_and(|u| {
                resolve_job_uri(&job.service, u).is_ok_and(|v| {
                    v == job.endpoint
                        || v == job.reported
                        || (matches!(v.scheme(), "http" | "https")
                            && v.username().is_empty()
                            && v.password().is_none()
                            && (v.path() == job.endpoint.path()
                                || job
                                    .endpoint
                                    .path()
                                    .rsplit_once("/ScanJobs/")
                                    .is_some_and(|(_, id)| v.path().strip_prefix("/ScanJobs/") == Some(id)))
                            && v.query().is_none()
                            && v.fragment().is_none())
                })
            }) {
                continue;
            }
            state.images = value("ImagesCompleted").and_then(|v| v.trim().parse().ok());
            match value("JobState") {
                Some("Completed") => state.completed = true,
                Some("Processing" | "Pending") => state.processing = true,
                Some(s @ ("Canceled" | "Aborted")) => state.problem = Some(format!("The scanner reported that the job was {s}.")),
                _ => {}
            }
        }
    }
    state
}

#[cfg(test)]
mod transfer_tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    fn accept_request(listener: &TcpListener, path: &str) -> std::net::TcpStream {
        listener.set_nonblocking(true).unwrap();
        let end = Instant::now() + Duration::from_secs(5);
        loop {
            match listener.accept() {
                Ok((stream, _)) => {
                    stream.set_nonblocking(false).unwrap();
                    stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
                    return stream;
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < end => std::thread::sleep(Duration::from_millis(5)),
                Err(e) => panic!("waiting for {path}: {e}"),
            }
        }
    }

    #[test]
    fn job_budget_limits_received_and_inspected_files_independently() {
        let expand: InspectPdf = |mut pdf| {
            pdf.resize(8, 0);
            Ok((pdf, 1))
        };
        let shrink: InspectPdf = |mut pdf| {
            pdf.truncate(4);
            Ok((pdf, 1))
        };
        for (inspect, requests, retained) in [(expand, 2, 1), (shrink, 3, 2)] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let scanner = Scanner::new(&listener.local_addr().unwrap().to_string()).unwrap().with_pdf_inspector(inspect);
            let job = scanner.job_location("one").unwrap();
            let worker = std::thread::spawn(move || {
                for _ in 0..requests {
                    let mut stream = accept_request(&listener, "NextDocument");
                    for line in BufReader::new(&stream).lines() {
                        if line.unwrap().is_empty() {
                            break;
                        }
                    }
                    stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\nConnection: close\r\n\r\n%PDF-A").unwrap();
                }
            });
            let mut output = Acquisition::default();
            let result =
                scanner.receive_with_limits(&job, true, &mut output, &|| false, &|_| {}, TransferLimits { job_bytes: 12, ..Default::default() });
            assert!(result.unwrap_err().contains("size limit"));
            assert_eq!(output.documents.len(), retained);
            worker.join().unwrap();
        }
    }

    #[test]
    fn feeder_retry_after_cannot_outlive_the_job_deadline_or_cancel() {
        for cancel in [false, true] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let scanner = Scanner::new(&listener.local_addr().unwrap().to_string()).unwrap();
            let job = scanner.job_location("one").unwrap();
            let worker_listener = listener.try_clone().unwrap();
            let (stop, stopped) = mpsc::channel();
            let worker = std::thread::spawn(move || {
                for (path, response) in [
                    ("NextDocument", "HTTP/1.1 503 Busy\r\nRetry-After: 60\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"),
                    ("ScannerStatus", "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n<ScannerStatus/>"),
                ] {
                    let mut stream = accept_request(&worker_listener, path);
                    let mut lines = BufReader::new(&stream).lines();
                    assert!(lines.next().unwrap().unwrap().contains(path));
                    for line in lines {
                        if line.unwrap().is_empty() {
                            break;
                        }
                    }
                    stream.write_all(response.as_bytes()).unwrap();
                }
                if cancel {
                    stop.send(()).unwrap();
                }
            });
            let mut output = Acquisition::default();
            let result = scanner.receive_with_limits(
                &job,
                true,
                &mut output,
                &|| stopped.try_recv().is_ok(),
                &|_| {},
                TransferLimits { retry: Duration::from_millis(650), ..Default::default() },
            );
            worker.join().unwrap();
            let error = result.unwrap_err();
            assert!(error.contains(if cancel { "cancelled" } else { "in time" }), "{error}");
            listener.set_nonblocking(true).unwrap();
            assert_eq!(listener.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
        }
    }

    #[test]
    fn retry_after_accepts_seconds_and_dates() {
        assert_eq!(retry_after("2"), Some(Duration::from_secs(2)));
        assert_eq!(retry_after("Sun, 06 Nov 1994 08:49:37 GMT"), Some(Duration::ZERO));
        assert!(retry_after("-1").is_none() && retry_after("later").is_none());
    }

    #[test]
    fn header_timeout_checks_job_and_retry_has_its_own_body_budget() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let scanner = Scanner::new(&listener.local_addr().unwrap().to_string()).unwrap();
        let job = scanner.job_location("one").unwrap();
        let alias = scanner.job_location("https://alias.local/eSCL/ScanJobs/one").unwrap();
        assert_eq!(alias.endpoint, job.endpoint);
        assert!(read_status("<ScannerStatus><JobInfo><JobUri>https://alias.local/eSCL/ScanJobs/one</JobUri><JobState>Processing</JobState></JobInfo></ScannerStatus>", Some(&alias), true).processing);
        let literal = scanner.job_location("/eSCL/ScanJobs/device:one").unwrap();
        assert_eq!(literal.endpoint.origin(), scanner.base.origin());
        assert_eq!(literal.endpoint.path(), "/eSCL/ScanJobs/device:one");
        assert!(scanner.job_location("https://alias.local/elsewhere/one").is_err());
        let server = std::thread::spawn(move || {
            let mut held = None;
            for (path, response) in [
                ("NextDocument", "hold"),
                ("ScannerStatus", "<ScannerStatus><JobInfo><JobUri>/ScanJobs/one</JobUri><JobState>Processing</JobState></JobInfo></ScannerStatus>"),
                ("NextDocument", "slow"),
                ("NextDocument", "gone"),
                ("ScannerStatus", "<ScannerStatus><JobInfo><JobUri>/ScanJobs/one</JobUri><JobState>Completed</JobState></JobInfo></ScannerStatus>"),
            ] {
                let mut stream = accept_request(&listener, path);
                let mut reader = BufReader::new(&stream);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                assert!(line.contains(&format!("/{path} HTTP/")));
                for line in reader.lines() {
                    if line.unwrap().is_empty() {
                        break;
                    }
                }
                match response {
                    "hold" => held = Some(stream),
                    "slow" => {
                        stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\nConnection: close\r\n\r\n").unwrap();
                        std::thread::sleep(Duration::from_millis(600));
                        stream.write_all(b"%PDF-B").unwrap();
                    }
                    "gone" => stream.write_all(b"HTTP/1.1 410 Gone\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap(),
                    xml => write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{xml}", xml.len()).unwrap(),
                }
            }
            drop(held);
        });
        let mut output = Acquisition { documents: vec![b"%PDF-A".to_vec()], warning: None };
        let result = scanner.receive_with_limits(
            &job,
            true,
            &mut output,
            &|| false,
            &|_| {},
            TransferLimits {
                inter_document: Duration::ZERO,
                headers: Duration::from_millis(180),
                retry: Duration::from_millis(400),
                body: Duration::from_secs(3),
                pdf_bytes: 6,
                job_bytes: JOB_LIMIT,
            },
        );
        server.join().unwrap();
        result.unwrap();
        assert_eq!(output.documents, [b"%PDF-A", b"%PDF-B"]);
    }

    #[test]
    fn service_relative_status_identifies_only_the_created_job() {
        let scanner = Scanner::new("http://scanner.local/custom/scan").unwrap();
        let job = scanner.job_location("ScanJobs/one").unwrap();
        for (uri, completed) in [("ScanJobs/one", true), ("one", true), ("ScanJobs/two", false)] {
            let xml = format!("<ScannerStatus><JobInfo><JobUri>{uri}</JobUri><JobState>Completed</JobState></JobInfo></ScannerStatus>");
            assert_eq!(read_status(&xml, Some(&job), true).completed, completed, "{uri}");
        }
    }

    #[test]
    fn hatch_open_and_short_job_uri_refer_to_the_correct_job() {
        let ipv6 = Scanner::new("fd00::8").unwrap();
        assert_eq!(ipv6.base.host_str(), Some("[fd00::8]"));
        let local = Scanner::new("192.168.1.12").unwrap().job_location("one").unwrap();
        let alias =
            "<ScannerStatus><JobInfo><JobUri>http://office.local/eSCL/ScanJobs/one</JobUri><JobState>Completed</JobState></JobInfo></ScannerStatus>";
        assert!(read_status(alias, Some(&local), true).completed);
        assert!(read_status(&alias.replace("/eSCL/ScanJobs/", "/ScanJobs/"), Some(&local), true).completed);
        assert!(!read_status(&alias.replace("ScanJobs/one", "ScanJobs/two"), Some(&local), true).completed);
        let job = Scanner::new("http://scanner.local/custom").unwrap().job_location("one").unwrap();
        let xml = "<ScannerStatus><AdfState>ScannerAdfHatchOpen</AdfState><JobInfo><JobUri>/ScanJobs/two</JobUri><ImagesCompleted>77</ImagesCompleted></JobInfo><JobInfo><JobUri>/ScanJobs/one</JobUri><ImagesCompleted>2</ImagesCompleted></JobInfo></ScannerStatus>";
        let status = read_status(xml, Some(&job), true);
        assert_eq!(status.images, Some(2));
        assert!(status.problem.unwrap().contains("HatchOpen"));
        for fault in ["Mispick", "MultipickDetected", "DuplexPageTooShort", "DuplexPageTooLong", "InputTrayFailed", "InputTrayOverloaded"] {
            let xml = xml.replace("HatchOpen", fault);
            assert!(read_status(&xml, None, true).problem.unwrap().contains(fault));
            assert!(read_status(&xml, None, false).problem.is_none());
        }
    }

    #[test]
    fn a_header_timeout_needs_confirmation_of_every_received_page() {
        for (images, complete) in [(Some(2), true), (Some(3), false), (None, false)] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let scan = Scanner::new(&listener.local_addr().unwrap().to_string()).unwrap().with_pdf_inspector(|doc| Ok((doc, 2)));
            let job = scan.job_location("one").unwrap();
            let worker = std::thread::spawn(move || {
                let mut held = None;
                for path in ["page", "wait", "status"] {
                    let mut s = accept_request(&listener, path);
                    let mut reader = BufReader::new(&s);
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    assert!(line.contains(if path == "status" { "/ScannerStatus " } else { "/NextDocument " }));
                    loop {
                        line.clear();
                        if reader.read_line(&mut line).unwrap() == 0 || line.trim().is_empty() {
                            break;
                        }
                    }
                    match path {
                        "page" => s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\nConnection: close\r\n\r\n%PDF-A").unwrap(),
                        "wait" => held = Some(s),
                        _ => {
                            let count = images.map(|v| format!("<ImagesCompleted>{v}</ImagesCompleted>")).unwrap_or_default();
                            let xml = format!(
                                "<ScannerStatus><JobInfo><JobUri>/ScanJobs/one</JobUri><JobState>Completed</JobState>{count}</JobInfo></ScannerStatus>"
                            );
                            write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{xml}", xml.len()).unwrap();
                        }
                    }
                }
                drop(held);
            });
            let mut output = Acquisition::default();
            let result = scan.receive_with_limits(
                &job,
                true,
                &mut output,
                &|| false,
                &|_| {},
                TransferLimits { headers: Duration::from_millis(200), ..TransferLimits::default() },
            );
            worker.join().unwrap();
            assert_eq!(result.is_ok(), complete);
            assert_eq!(output.documents, [b"%PDF-A"]);
        }
    }
}
