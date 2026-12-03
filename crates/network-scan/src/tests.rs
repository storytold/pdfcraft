use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::*;

fn caps() -> String {
    let mut result = String::from(
        r#"<s:ScannerCapabilities xmlns:s="http://schemas.hp.com/imaging/escl/2011/05/03" xmlns:p="http://www.pwg.org/schemas/2010/12/sm"><p:Version>2.62</p:Version><p:MakeAndModel>Office scanner</p:MakeAndModel>"#,
    );
    for (name, colour, dpi) in [("PlatenInputCaps", "RGB24", 100), ("AdfDuplexInputCaps", "Grayscale8", 300)] {
        result.push_str(&format!("<s:{name}><s:MaxWidth>2550</s:MaxWidth><s:MaxHeight>4200</s:MaxHeight><s:SettingProfiles><s:SettingProfile><s:ColorMode>{colour}</s:ColorMode><p:DocumentFormat>application/pdf</p:DocumentFormat><s:DiscreteResolution><s:XResolution>{dpi}</s:XResolution><s:YResolution>{dpi}</s:YResolution></s:DiscreteResolution></s:SettingProfile></s:SettingProfiles></s:{name}>"));
    }
    result.push_str("</s:ScannerCapabilities>");
    result
}

struct Reply(&'static str, &'static str, u16, &'static str, Vec<u8>);

fn serve(replies: Vec<Reply>) -> (Scanner, std::thread::JoinHandle<()>) {
    serve_with_cancel(replies, None)
}

fn serve_with_cancel(replies: Vec<Reply>, cancel_on_transfer: Option<std::sync::Arc<AtomicBool>>) -> (Scanner, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let scanner = Scanner::new(&listener.local_addr().unwrap().to_string()).unwrap();
    listener.set_nonblocking(true).unwrap();
    let server = std::thread::spawn(move || {
        let mut held_transfer = None;
        for Reply(method, path, status, headers, body) in replies {
            let deadline = Instant::now() + Duration::from_secs(8);
            let stream = loop {
                match listener.accept() {
                    Ok((s, _)) => break s,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
                    Err(e) => panic!("waiting for {method} {path}: {e}"),
                }
            };
            stream.set_nonblocking(false).unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(4))).unwrap();
            let mut request = BufReader::new(stream);
            let mut line = String::new();
            request.read_line(&mut line).unwrap();
            assert_eq!(line.split_whitespace().take(2).collect::<Vec<_>>(), [method, path]);
            let mut length = 0;
            loop {
                line.clear();
                request.read_line(&mut line).unwrap();
                if line.trim().is_empty() {
                    break;
                }
                if let Some((key, value)) = line.split_once(':')
                    && key.eq_ignore_ascii_case("content-length")
                {
                    length = value.trim().parse().unwrap();
                }
            }
            let mut ticket = vec![0; length];
            request.read_exact(&mut ticket).unwrap();
            if method == "POST" {
                let xml = String::from_utf8(ticket).unwrap();
                let doc = roxmltree::Document::parse(&xml).unwrap();
                for (key, value) in [
                    ("InputSource", "Feeder"),
                    ("Duplex", "true"),
                    ("ColorMode", "Grayscale8"),
                    ("XResolution", "300"),
                    ("Width", "2550"),
                    ("Height", "3300"),
                    ("DocumentFormat", "application/pdf"),
                ] {
                    assert!(doc.descendants().any(|n| n.tag_name().name() == key && n.text() == Some(value)), "{key}");
                }
            }
            let mut stream = request.into_inner();
            if method == "GET"
                && path == NEXT
                && let Some(stop) = &cancel_on_transfer
            {
                held_transfer = Some(stream);
                stop.store(true, Ordering::Release);
                continue;
            }
            let length = if headers.contains("Transfer-Encoding: chunked") { String::new() } else { format!("Content-Length: {}\r\n", body.len()) };
            write!(stream, "HTTP/1.1 {status} Reply\r\n{headers}{length}Connection: close\r\n\r\n").unwrap();
            stream.write_all(&body).unwrap();
            if method == "DELETE"
                && let Some(mut waiting) = held_transfer.take()
            {
                waiting.write_all(b"HTTP/1.1 410 Gone\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
            }
        }
    });
    (scanner, server)
}

const JOB: &str = "/eSCL/ScanJobs/one";
const NEXT: &str = "/eSCL/ScanJobs/one/NextDocument";
fn create() -> Reply {
    Reply("POST", "/eSCL/ScanJobs", 201, "Location: /eSCL/ScanJobs/one\r\n", Vec::new())
}
fn duplex() -> Settings {
    Settings { source: Source::Duplex, colour: Colour::Gray, paper: Paper::Letter, dpi: 300 }
}
fn status(adf: &str) -> Reply {
    Reply("GET", "/eSCL/ScannerStatus", 200, "", format!("<ScannerStatus><AdfState>{adf}</AdfState></ScannerStatus>").into_bytes())
}

#[test]
fn capabilities_do_not_feed_paper_or_mix_source_settings() {
    let (scanner, server) = serve(vec![Reply("GET", "/eSCL/ScannerCapabilities", 200, "", caps().into_bytes())]);
    let caps = scanner.capabilities().unwrap();
    assert_eq!(caps.sources(), [Source::Glass, Source::Duplex]);
    assert_eq!(caps.resolutions(Source::Duplex, Colour::Gray), [300]);
    assert!(caps.resolutions(Source::Duplex, Colour::Colour).is_empty());
    assert!(caps.ticket(Settings { dpi: 100, ..duplex() }).is_err());
    server.join().unwrap();
}

#[test]
fn both_sides_arrive_in_device_order_once() {
    let (scanner, server) = serve(vec![
        create(),
        Reply("GET", NEXT, 200, "", b"%PDF-front".to_vec()),
        Reply("GET", NEXT, 200, "", b"%PDF-back".to_vec()),
        Reply("GET", NEXT, 404, "", vec![]),
        status("ScannerAdfEmpty"),
    ]);
    let complete = scanner.acquire(&Capabilities::parse(&caps()).unwrap(), duplex(), || false, |_| {}).unwrap();
    assert_eq!(complete.documents, [b"%PDF-front".to_vec(), b"%PDF-back".to_vec()]);
    assert!(complete.warning.is_none());
    server.join().unwrap();
}

#[test]
fn reports_partial_bytes_for_fixed_and_chunked_transfers_without_guessing_a_job_total() {
    use std::sync::Mutex;
    let mut first = b"%PDF-front".to_vec();
    first.resize(128 * 1024, b' ');
    let mut second = b"%PDF-back".to_vec();
    second.resize(96 * 1024, b' ');
    let mut chunk = format!("{:x}\r\n", second.len()).into_bytes();
    chunk.extend_from_slice(&second);
    chunk.extend_from_slice(b"\r\n0\r\n\r\n");
    let (scanner, server) = serve(vec![
        create(),
        Reply("GET", NEXT, 200, "", first.clone()),
        Reply("GET", NEXT, 200, "Transfer-Encoding: chunked\r\n", chunk),
        Reply("GET", NEXT, 410, "", vec![]),
        status("ScannerAdfEmpty"),
    ]);
    let seen = Mutex::new(Vec::new());
    let job = scanner.acquire_with_progress(&Capabilities::parse(&caps()).unwrap(), duplex(), || false, |ev| seen.lock().unwrap().push(ev)).unwrap();
    let events = seen.into_inner().unwrap();
    assert!(
        events.iter().any(
            |e| matches!(e, ScanEvent::Receiving { transfer: 1, bytes, length: Some(n) } if 0 < *bytes && bytes < n && *n == first.len() as u64)
        )
    );
    assert!(
        events.iter().any(|e| matches!(e, ScanEvent::Receiving { transfer: 2, bytes, length: None } if 0 < *bytes && *bytes < second.len() as u64))
    );
    assert_eq!(
        events
            .iter()
            .filter_map(|e| match e {
                ScanEvent::Received(n) => Some(*n),
                _ => None,
            })
            .collect::<Vec<_>>(),
        [1, 2]
    );
    assert_eq!(job.documents, [first, second]);
    server.join().unwrap();
}

#[test]
fn jam_keeps_previously_delivered_documents() {
    let (scanner, server) = serve(vec![
        create(),
        Reply("GET", NEXT, 200, "", b"%PDF-front".to_vec()),
        Reply("GET", NEXT, 503, "", vec![]),
        status("ScannerAdfJam"),
        Reply("DELETE", JOB, 204, "", vec![]),
    ]);
    let partial = scanner.acquire(&Capabilities::parse(&caps()).unwrap(), duplex(), || false, |_| {}).unwrap();
    assert_eq!(partial.documents.len(), 1);
    assert!(partial.warning.unwrap().contains("Jam"));
    server.join().unwrap();
}

#[test]
fn cancellation_releases_the_job_and_keeps_received_data() {
    let stop = AtomicBool::new(false);
    let (scanner, server) = serve(vec![create(), Reply("GET", NEXT, 200, "", b"%PDF-front".to_vec()), Reply("DELETE", JOB, 200, "", vec![])]);
    let partial = scanner
        .acquire(&Capabilities::parse(&caps()).unwrap(), duplex(), || stop.load(Ordering::Relaxed), |_| stop.store(true, Ordering::Relaxed))
        .unwrap();
    assert_eq!(partial.documents.len(), 1);
    assert!(partial.warning.unwrap().contains("cancelled"));
    server.join().unwrap();
}

#[test]
fn empty_feeder_creates_no_document() {
    let (scanner, server) =
        serve(vec![create(), Reply("GET", NEXT, 503, "", vec![]), status("ScannerAdfEmpty"), Reply("DELETE", JOB, 204, "", vec![])]);
    let error = scanner.acquire(&Capabilities::parse(&caps()).unwrap(), duplex(), || false, |_| {}).unwrap_err();
    assert!(error.contains("empty"));
    server.join().unwrap();
}

#[test]
fn cancellation_stops_the_feeder_while_next_document_is_blocked() {
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let (scanner, server) =
        serve_with_cancel(vec![create(), Reply("GET", NEXT, 200, "", vec![]), Reply("DELETE", JOB, 204, "", vec![])], Some(stop.clone()));
    let err = scanner.acquire(&Capabilities::parse(&caps()).unwrap(), duplex(), || stop.load(Ordering::Acquire), |_| {}).unwrap_err();
    assert!(err.contains("cancelled"));
    server.join().unwrap();
}

#[test]
fn last_sheet_can_be_processing_after_the_tray_empties() {
    let active=b"<ScannerStatus><AdfState>ScannerAdfEmpty</AdfState><JobInfo><JobUri>/eSCL/ScanJobs/one</JobUri><JobState>Processing</JobState></JobInfo></ScannerStatus>";
    let (scanner, server) = serve(vec![
        create(),
        Reply("GET", NEXT, 503, "", vec![]),
        Reply("GET", "/eSCL/ScannerStatus", 200, "", active.to_vec()),
        Reply("GET", NEXT, 200, "", b"%PDF-last".to_vec()),
        Reply("GET", NEXT, 410, "", vec![]),
        status("ScannerAdfEmpty"),
    ]);
    let result = scanner.acquire(&Capabilities::parse(&caps()).unwrap(), duplex(), || false, |_| {}).unwrap();
    assert_eq!(result.documents, [b"%PDF-last"]);
    assert!(result.warning.is_none());
    server.join().unwrap();
}
