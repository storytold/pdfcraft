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

#[derive(Clone, Debug)]
pub struct Scanner {
    base: Url,
    agent: Agent,
}

/// A feeder can jam after delivering documents. Keep the complete transfers and explain how the job ended.
#[derive(Debug, Default)]
pub struct Acquisition {
    pub documents: Vec<Vec<u8>>,
    pub warning: Option<String>,
}

impl Scanner {
    pub fn new(address: &str) -> Result<Self, String> {
        let input = address.trim();
        if input.is_empty() || input.len() > 512 {
            return Err("Enter the scanner's local network address.".into());
        }
        let value = if input.contains("://") { input.to_owned() } else { format!("http://{input}") };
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
        let config = Agent::config_builder()
            .proxy(None)
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(5)))
            .timeout_resolve(Some(Duration::from_secs(5)))
            .timeout_global(Some(Duration::from_secs(60)))
            .build();
        Ok(Self { base, agent: Agent::with_parts(config, DefaultConnector::default(), LanResolver) })
    }

    fn endpoint(&self, path: &str) -> Result<Url, String> {
        self.base.join(path).map_err(|e| e.to_string())
    }

    fn xml(&self, path: &str) -> Result<String, String> {
        let mut response = self.agent.get(self.endpoint(path)?.as_str()).call().map_err(|e| format!("Cannot reach the scanner: {e}"))?;
        if response.status() != 200 {
            return Err(format!("The scanner returned HTTP {} for {path}.", response.status()));
        }
        let bytes = response.body_mut().with_config().limit(XML_LIMIT).read_to_vec().map_err(|e| e.to_string())?;
        String::from_utf8(bytes).map_err(|_| "The scanner returned invalid XML text.".into())
    }

    pub fn capabilities(&self) -> Result<Capabilities, String> {
        Capabilities::parse(&self.xml("ScannerCapabilities")?)
    }

    fn job_location(&self, location: &str) -> Result<Url, String> {
        let jobs = self.endpoint("ScanJobs/")?;
        let url = if location.trim().is_empty() {
            return Err("The scanner returned an empty job location.".into());
        } else if !location.contains('/') && !location.contains(':') {
            jobs.join(location)
        } else {
            self.base.join(location)
        }
        .map_err(|e| e.to_string())?;
        let suffix = url.path().strip_prefix(jobs.path()).unwrap_or_default();
        if url.origin() != jobs.origin()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
            || url.query().is_some()
            || suffix.is_empty()
            || !suffix.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b':'))
        {
            return Err("The scanner returned a job location outside its scan service.".into());
        }
        Ok(url)
    }

    /// Never retry creation: a timed out POST might already be feeding the first sheet.
    pub fn acquire(
        &self,
        caps: &Capabilities,
        settings: Settings,
        cancelled: impl Fn() -> bool + Sync,
        progress: impl Fn(usize),
    ) -> Result<Acquisition, String> {
        let ticket = caps.ticket(settings)?;
        if cancelled() {
            return Err("Scan cancelled.".into());
        }
        let res = self
            .agent
            .post(self.endpoint("ScanJobs")?.as_str())
            .header("Content-Type", "text/xml; charset=utf-8")
            .send(ticket.as_bytes())
            .map_err(|e| format!("Could not confirm job creation: {e}. Check the scanner before retrying."))?;
        let feeder = settings.source != Source::Glass;
        if res.status() != 201 {
            return Err(self.explain(res.status().as_u16(), None, feeder));
        }
        let location =
            res.headers().get("Location").and_then(|v| v.to_str().ok()).ok_or("The scanner accepted the job without returning its location.")?;
        let job = self.job_location(location)?;
        let mut output = Acquisition::default();
        // A feeder may wait for a full stack before sending one PDF. Release it even while the worker
        // is blocked inside NextDocument. The monitor exits as soon as this job's receiver finishes.
        let (result, released) = std::thread::scope(|scope| {
            let (finished, stop) = mpsc::channel::<()>();
            let (current, stopped) = (&job, &cancelled);
            let monitor = scope.spawn(move || {
                loop {
                    match stop.recv_timeout(Duration::from_millis(150)) {
                        Err(RecvTimeoutError::Timeout) if stopped() => return self.release(current),
                        Err(RecvTimeoutError::Timeout) => continue,
                        _ => return false,
                    }
                }
            });
            let result = self.receive(&job, feeder, &mut output, &cancelled, &progress);
            drop(finished);
            (result, monitor.join().unwrap_or(false))
        });
        let result = if cancelled() { Err("Scan cancelled.".into()) } else { result };
        if let Err(message) = result {
            let detail = if released || self.release(&job) { message } else { format!("{message} Check the scanner before starting another job.") };
            if output.documents.is_empty() {
                return Err(detail);
            }
            output.warning = Some(detail);
        }
        Ok(output)
    }

    fn release(&self, job: &Url) -> bool {
        self.agent
            .delete(job.as_str())
            .config()
            .timeout_global(Some(Duration::from_secs(5)))
            .build()
            .call()
            .is_ok_and(|r| r.status().is_success() || matches!(r.status().as_u16(), 404 | 410))
    }

    fn receive(
        &self,
        job: &Url,
        feeder: bool,
        output: &mut Acquisition,
        cancelled: &impl Fn() -> bool,
        progress: &impl Fn(usize),
    ) -> Result<(), String> {
        let next = format!("{}/NextDocument", job.as_str());
        let mut bytes: u64 = 0;
        let mut waiting = Instant::now();
        loop {
            if cancelled() {
                return Err("Scan cancelled.".into());
            }
            let mut res = self
                .agent
                .get(&next)
                .config()
                .timeout_global(Some(Duration::from_secs(300)))
                .build()
                .call()
                .map_err(|e| format!("The scanner transfer stopped: {e}"))?;
            if cancelled() {
                return Err("Scan cancelled.".into());
            }
            match res.status().as_u16() {
                200 => {
                    if output.documents.len() >= MAX_DOCUMENTS {
                        return Err("The scan reached the document limit.".into());
                    }
                    let pdf = res
                        .body_mut()
                        .with_config()
                        .limit(PDF_LIMIT.min(JOB_LIMIT - bytes))
                        .read_to_vec()
                        .map_err(|e| format!("Could not read the scanned PDF: {e}"))?;
                    if !pdf.starts_with(b"%PDF-") {
                        return Err("The scanner returned a document that is not a PDF.".into());
                    }
                    bytes += pdf.len() as u64;
                    output.documents.push(pdf);
                    progress(output.documents.len());
                    waiting = Instant::now();
                }
                status @ (404 | 410 | 503) => {
                    let state = self.xml("ScannerStatus").ok().map(|xml| read_status(&xml, Some(job), feeder)).unwrap_or_default();
                    if let Some(error) = state.problem {
                        return Err(error);
                    }
                    if !output.documents.is_empty() && (status != 503 || state.completed) {
                        return Ok(());
                    }
                    if state.empty && output.documents.is_empty() && !state.processing {
                        return Err("The document feeder is empty.".into());
                    }
                    if status == 503 && !state.completed && waiting.elapsed() < Duration::from_secs(40) {
                        std::thread::sleep(Duration::from_millis(350));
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

    fn explain(&self, status: u16, job: Option<&Url>, feeder: bool) -> String {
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

#[derive(Default)]
struct State {
    empty: bool,
    completed: bool,
    processing: bool,
    problem: Option<String>,
}

fn read_status(xml: &str, job: Option<&Url>, feeder: bool) -> State {
    let Ok(doc) = roxmltree::Document::parse(xml) else { return State::default() };
    let nodes = doc.root_element().descendants();
    let adf = nodes.clone().find(|n| n.tag_name().name() == "AdfState").and_then(|n| n.text()).unwrap_or("");
    let mut state = State { empty: feeder && adf == "ScannerAdfEmpty", ..State::default() };
    if feeder && (adf.contains("Jam") || adf.contains("DoorOpen") || adf.contains("CoverOpen")) {
        state.problem = Some(format!("The feeder needs attention ({adf})."));
    }
    if let Some(job) = job {
        for info in nodes.filter(|n| n.tag_name().name() == "JobInfo") {
            let value = |name: &str| info.children().find(|n| n.tag_name().name() == name).and_then(|n| n.text());
            if !value("JobUri").is_some_and(|u| job.join(u).is_ok_and(|v| v.path() == job.path())) {
                continue;
            }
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
