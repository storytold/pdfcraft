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

struct Server {
    stop: std::sync::mpsc::Sender<()>,
    thread: std::thread::JoinHandle<()>,
}
impl Server {
    fn join(self) -> std::thread::Result<()> {
        drop(self.stop);
        self.thread.join()
    }
}

fn serve(replies: Vec<Reply>) -> (Scanner, Server) {
    serve_with_cancel(replies, None)
}

fn serve_terminal_status(listener: &TcpListener, stopped: &std::sync::mpsc::Receiver<()>, response: &[u8]) {
    while matches!(stopped.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty)) {
        match listener.accept() {
            Ok((mut s, _)) => {
                s.set_nonblocking(false).unwrap();
                s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
                let mut line = String::new();
                let mut reader = BufReader::new(&s);
                reader.read_line(&mut line).unwrap();
                assert!(line.starts_with("GET /eSCL/ScannerStatus "));
                loop {
                    line.clear();
                    if reader.read_line(&mut line).unwrap() == 0 || line.trim().is_empty() {
                        break;
                    }
                }
                s.write_all(response).unwrap();
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(5)),
            Err(e) => panic!("{e}"),
        }
    }
}

fn serve_with_cancel(replies: Vec<Reply>, cancel_on_transfer: Option<std::sync::Arc<AtomicBool>>) -> (Scanner, Server) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let scanner = Scanner::new(&listener.local_addr().unwrap().to_string()).unwrap();
    listener.set_nonblocking(true).unwrap();
    let (stop, stopped) = std::sync::mpsc::channel();
    let server = std::thread::spawn(move || {
        let mut held_transfer = None;
        let mut last_pdf = None::<Instant>;
        let mut replies = replies.into_iter().peekable();
        let mut waiting_for_poll: Option<(std::net::TcpStream, Vec<u8>)> = None;
        while let Some(Reply(method, path, ..)) = replies.peek() {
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
            let request_line = line.clone();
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
            let actual = request_line.split_whitespace().take(2).collect::<Vec<_>>();
            if actual == ["GET", "/eSCL/ScannerStatus"] && (*path != "/eSCL/ScannerStatus" || waiting_for_poll.is_some()) {
                let mut stream = request.into_inner();
                stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 16\r\nConnection: close\r\n\r\n<ScannerStatus/>").unwrap();
                if let Some((mut pending, response)) = waiting_for_poll.take() {
                    pending.write_all(&response).unwrap();
                }
                continue;
            }
            assert_eq!(actual, [*method, *path]);
            let Reply(method, path, status, headers, body) = replies.next().unwrap();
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
                    ("ContentRegionUnits", "escl:ThreeHundredthsOfInches"),
                    ("DocumentFormat", "application/pdf"),
                ] {
                    assert!(doc.descendants().any(|n| n.tag_name().name() == key && n.text() == Some(value)), "{key}");
                }
            }
            let mut stream = request.into_inner();
            if headers == "hold for cancel"
                && let Some(stop) = &cancel_on_transfer
            {
                held_transfer = Some(stream);
                stop.store(true, Ordering::Release);
                continue;
            }
            if headers == "hold for cancel during body" {
                stream.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n%PDF-incomplete").unwrap();
                held_transfer = Some(stream);
                continue;
            }
            let headers = if headers == "after feeder pause" {
                assert!(last_pdf.expect("previous document").elapsed() >= Duration::from_secs(1));
                ""
            } else {
                headers
            };
            if path == NEXT && status == 200 {
                last_pdf = Some(Instant::now());
            }
            let hold_for_poll = headers == "hold for status";
            let headers = if hold_for_poll { "" } else { headers };
            let length = if headers == "close delimited" || headers.contains("Transfer-Encoding: chunked") {
                String::new()
            } else {
                format!("Content-Length: {}\r\n", body.len())
            };
            let headers = if headers == "close delimited" { "" } else { headers };
            let mut response = format!("HTTP/1.1 {status} Reply\r\n{headers}{length}Connection: close\r\n\r\n").into_bytes();
            let terminal = path == "/eSCL/ScannerStatus" && replies.peek().is_none() && body.windows(9).any(|s| s == b"Completed");
            response.extend(body);
            if hold_for_poll {
                waiting_for_poll = Some((stream, response));
            } else {
                stream.write_all(&response).unwrap();
                drop(stream);
                if terminal {
                    serve_terminal_status(&listener, &stopped, &response);
                }
            }
        }
        assert!(waiting_for_poll.is_none());
        if let Some(mut held) = held_transfer {
            held.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            let mut byte = [0];
            match held.read(&mut byte) {
                Ok(0) => {}
                Err(e) if matches!(e.kind(), std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted) => {}
                other => panic!("client must close the pending read: {other:?}"),
            }
        }
    });
    (scanner, Server { stop, thread: server })
}

const JOB: &str = "/eSCL/ScanJobs/one";
const NEXT: &str = "/eSCL/ScanJobs/one/NextDocument";
fn create() -> Reply {
    Reply("POST", "/eSCL/ScanJobs", 201, "Location: /eSCL/ScanJobs/one\r\n", Vec::new())
}
fn duplex() -> Settings {
    Settings { source: Source::Duplex, colour: Colour::Gray, paper: Paper::Letter, dpi: 300 }
}

#[test]
fn cancelling_an_unconfirmed_creation_interrupts_the_single_post() {
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let (scanner, server) = serve_with_cancel(vec![Reply("POST", "/eSCL/ScanJobs", 201, "hold for cancel", Vec::new())], Some(stop.clone()));
    let error = scanner.acquire(&Capabilities::parse(&caps()).unwrap(), duplex(), || stop.load(Ordering::Acquire), |_| {}).unwrap_err();
    assert!(error.contains("creation could be confirmed"), "{error}");
    server.join().unwrap();
}

#[test]
fn close_delimited_eof_preserves_only_the_finished_pdf() {
    let front = b"%PDF-first\n%%EOF\n";
    let (scanner, server) = serve(vec![
        create(),
        Reply("GET", NEXT, 200, "close delimited", front.to_vec()),
        Reply("GET", NEXT, 200, "close delimited", b"%PDF-unfinished".to_vec()),
        Reply("DELETE", JOB, 204, "", vec![]),
    ]);
    let scan = scanner.acquire(&Capabilities::parse(&caps()).unwrap(), duplex(), || false, |_| {}).unwrap();
    assert_eq!(scan.documents, [front]);
    assert!(scan.warning.unwrap().contains("complete PDF"));
    server.join().unwrap();
}

#[test]
fn terminal_job_with_more_images_than_delivered_pages_is_partial() {
    let (scanner,server)=serve(vec![
        create(),Reply("GET",NEXT,200,"",b"%PDF-A".to_vec()),
        Reply("GET",NEXT,410,"",vec![]),
        Reply("GET","/eSCL/ScannerStatus",200,"",b"<ScannerStatus><JobInfo><JobUri>/ScanJobs/one</JobUri><JobState>Completed</JobState><ImagesCompleted>3</ImagesCompleted></JobInfo></ScannerStatus>".to_vec()),
        Reply("DELETE",JOB,204,"",vec![]),
    ]);
    let result =
        scanner.with_pdf_inspector(|bytes| Ok((bytes, 2))).acquire(&Capabilities::parse(&caps()).unwrap(), duplex(), || false, |_| {}).unwrap();
    assert_eq!(result.documents, [b"%PDF-A"]);
    assert!(result.warning.unwrap().contains("3 scanned images"));
    server.join().unwrap();
}
fn status(adf: &str) -> Reply {
    Reply("GET", "/eSCL/ScannerStatus", 200, "", format!("<ScannerStatus><AdfState>{adf}</AdfState></ScannerStatus>").into_bytes())
}

#[test]
fn named_profile_keeps_the_referring_duplex_area() {
    let xml = caps();
    let start = xml.rfind("<s:SettingProfile>").unwrap();
    let end = start + xml[start..].find("</s:SettingProfile>").unwrap() + "</s:SettingProfile>".len();
    let definition = xml[start..end].replacen("<s:SettingProfile>", "<s:SettingProfile name=\"shared\">", 1);
    let xml = xml
        .replace(&xml[start..end], "<s:SettingProfile ref=\"shared\"/>")
        .replace("</s:ScannerCapabilities>", &format!("{definition}</s:ScannerCapabilities>"));
    let xml = xml.replace(
        "<s:AdfDuplexInputCaps><s:MaxWidth>2550</s:MaxWidth><s:MaxHeight>4200",
        "<s:AdfDuplexInputCaps><s:MaxWidth>2600</s:MaxWidth><s:MaxHeight>4400",
    );
    let reference = "<s:SettingProfile ref=\"shared\"/>";
    let xml = xml.replace(reference, &reference.repeat(3)).replacen("</s:SettingProfiles>", &format!("{reference}</s:SettingProfiles>"), 1);
    let caps = Capabilities::parse(&xml).unwrap();
    let mut duplex_profiles = caps.profiles.iter().filter(|p| p.mode == Source::Duplex);
    let duplex_dpi = &duplex_profiles.next().unwrap().resolutions;
    assert!(duplex_profiles.next().is_none());
    assert!(caps.profiles.iter().any(|p| p.mode == Source::Glass && std::sync::Arc::ptr_eq(duplex_dpi, &p.resolutions)));
    let ticket = caps.ticket(Settings { paper: Paper::Full, ..duplex() }).unwrap();
    let doc = roxmltree::Document::parse(&ticket).unwrap();
    for (name, expected) in [("Width", "2600"), ("Height", "4400")] {
        assert!(doc.descendants().any(|n| n.tag_name().name() == name && n.text() == Some(expected)));
    }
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
fn resolution_groups_do_not_leak_across_colour_modes() {
    fn group(colour: &str, min: u32, max: u32) -> String {
        let axes = ["X", "Y"]
            .map(|axis| format!("<s:{axis}ResolutionRange><s:Min>{min}</s:Min><s:Max>{max}</s:Max><s:Step>100</s:Step></s:{axis}ResolutionRange>"))
            .join("");
        format!("<s:SupportedResolutions><s:ColorMode>{colour}</s:ColorMode><s:ResolutionRange>{axes}</s:ResolutionRange></s:SupportedResolutions>")
    }
    let xml = caps().replace(
        "<s:ColorMode>Grayscale8</s:ColorMode>",
        &format!("<s:ColorMode>Grayscale8</s:ColorMode>{}{}", group("RGB24", 300, 600), group("Grayscale8", 100, 200)),
    );
    let caps = Capabilities::parse(&xml).unwrap();
    assert_eq!(caps.resolutions(Source::Duplex, Colour::Gray), [100, 200, 300]);
    assert!(caps.ticket(Settings { dpi: 600, ..duplex() }).is_err());
    assert!(caps.ticket(Settings { dpi: 600, colour: Colour::Colour, ..duplex() }).is_ok());
}

#[test]
fn active_gone_response_keeps_both_feeder_documents() {
    let active=b"<ScannerStatus><AdfState>ScannerAdfEmpty</AdfState><JobInfo><JobUri>/ScanJobs/one</JobUri><JobState>Processing</JobState></JobInfo></ScannerStatus>";
    let (scanner, server) = serve(vec![
        create(),
        Reply("GET", NEXT, 200, "", b"%PDF-A".to_vec()),
        Reply("GET", NEXT, 410, "", vec![]),
        Reply("GET", "/eSCL/ScannerStatus", 200, "", active.to_vec()),
        Reply("GET", NEXT, 410, "", vec![]),
        Reply("GET", "/eSCL/ScannerStatus", 200, "", b"<ScannerStatus/>".to_vec()),
        Reply("GET", NEXT, 200, "", b"%PDF-B".to_vec()),
        Reply("GET", NEXT, 410, "", vec![]),
        Reply(
            "GET",
            "/eSCL/ScannerStatus",
            200,
            "",
            b"<ScannerStatus><JobInfo><JobUri>/ScanJobs/one</JobUri><JobState>Completed</JobState></JobInfo></ScannerStatus>".to_vec(),
        ),
    ]);
    let result = scanner.acquire(&Capabilities::parse(&caps()).unwrap(), duplex(), || false, |_| {}).unwrap();
    assert_eq!(result.documents, [b"%PDF-A", b"%PDF-B"]);
    assert!(result.warning.is_none());
    server.join().unwrap();
}

#[test]
fn range_and_discrete_resolutions_remain_bound_to_the_pdf_profile() {
    let range = |xmin, xmax, xstep, ymin, ymax, ystep| {
        format!(
            "<s:ResolutionRange><s:XResolutionRange><s:Min>{xmin}</s:Min><s:Max>{xmax}</s:Max><s:Step>{xstep}</s:Step></s:XResolutionRange><s:YResolutionRange><s:Min>{ymin}</s:Min><s:Max>{ymax}</s:Max><s:Step>{ystep}</s:Step></s:YResolutionRange></s:ResolutionRange>"
        )
    };
    let old = "<s:DiscreteResolution><s:XResolution>300</s:XResolution><s:YResolution>300</s:YResolution></s:DiscreteResolution>";
    let read = |fragment: String| Capabilities::parse(&caps().replace(old, &fragment)).unwrap();
    for (fragment, expected) in [
        (range(150u32, 600u32, 150u32, 150u32, 600u32, 150u32), vec![150, 300, 450, 600]),
        (range(150, 700, 150, 100, 700, 100), vec![300, 600]),
        (range(283, 289, 7, 281, 288, 2) + old, vec![283, 300]),
        (range(1, 9, 2, 2, 8, 2), vec![]),
        (range(150, 600, 0, 150, 600, 1), vec![]),
        (range(u32::MAX, u32::MAX, u32::MAX, u32::MAX, u32::MAX, u32::MAX - 1), vec![u32::MAX]),
    ] {
        let caps = read(fragment);
        assert_eq!(caps.resolutions(Source::Duplex, Colour::Gray), expected);
        for dpi in expected {
            let ticket = caps.ticket(Settings { dpi, ..duplex() }).unwrap();
            for axis in ["X", "Y"] {
                assert!(ticket.contains(&format!("<scan:{axis}Resolution>{dpi}</scan:{axis}Resolution>")));
            }
        }
        assert!(caps.resolutions(Source::Duplex, Colour::Colour).is_empty());
    }
    let huge = read(range(0, u32::MAX, 1, 0, u32::MAX, 1));
    let values = huge.resolutions(Source::Duplex, Colour::Gray);
    assert!(values.contains(&1) && values.contains(&300) && values.contains(&u32::MAX) && values.len() <= 32);
}

#[test]
fn temporary_missing_document_during_active_feeder_does_not_drop_the_back() {
    let active = b"<ScannerStatus><AdfState>ScannerAdfEmpty</AdfState><JobInfo><JobUri>/eSCL/ScanJobs/one</JobUri><JobState>Processing</JobState></JobInfo></ScannerStatus>";
    let (scanner, server) = serve(vec![
        create(),
        Reply("GET", NEXT, 200, "", b"%PDF-A".to_vec()),
        Reply("GET", NEXT, 404, "", vec![]),
        Reply("GET", "/eSCL/ScannerStatus", 200, "", active.to_vec()),
        Reply("GET", NEXT, 200, "", b"%PDF-B".to_vec()),
        Reply("GET", NEXT, 404, "", vec![]),
        status("ScannerAdfEmpty"),
        Reply("GET", NEXT, 404, "", vec![]),
        status("ScannerAdfEmpty"),
        Reply("GET", NEXT, 404, "", vec![]),
        Reply(
            "GET",
            "/eSCL/ScannerStatus",
            200,
            "",
            b"<ScannerStatus><JobInfo><JobUri>/ScanJobs/one</JobUri><JobState>Completed</JobState></JobInfo></ScannerStatus>".to_vec(),
        ),
    ]);
    let result = scanner.acquire(&Capabilities::parse(&caps()).unwrap(), duplex(), || false, |_| {}).unwrap();
    assert_eq!(result.documents, [b"%PDF-A", b"%PDF-B"]);
    assert!(result.warning.is_none());
    server.join().unwrap();
}

#[test]
fn cancelled_transfers_close_before_the_server_releases_headers_or_body() {
    for (held, final_delete) in [("hold for cancel", 204), ("hold for cancel during body", 503)] {
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let (scanner, server) = serve_with_cancel(
            vec![
                create(),
                Reply("GET", NEXT, 200, "", b"%PDF-complete".to_vec()),
                Reply("GET", NEXT, 200, held, vec![]),
                Reply("DELETE", JOB, 503, "", vec![]),
                Reply("DELETE", JOB, final_delete, "", vec![]),
            ],
            Some(stop.clone()),
        );
        let (started, receiving) = std::sync::mpsc::channel();
        let result = std::thread::scope(|scope| {
            if held == "hold for cancel during body" {
                let stop = stop.clone();
                scope.spawn(move || {
                    receiving.recv_timeout(Duration::from_secs(4)).expect("partial body must reach the client");
                    std::thread::sleep(Duration::from_millis(100));
                    stop.store(true, Ordering::Release);
                });
            }
            scanner.acquire_with_progress(
                &Capabilities::parse(&caps()).unwrap(),
                duplex(),
                || stop.load(Ordering::Acquire),
                |event| {
                    if matches!(event, ScanEvent::Receiving { transfer: 2, .. }) {
                        let _ = started.send(());
                    }
                },
            )
        })
        .unwrap();
        assert_eq!(result.documents, [b"%PDF-complete"]);
        let warning = result.warning.unwrap();
        assert!(warning.contains("cancelled"));
        assert_eq!(warning.contains("Could not confirm"), final_delete == 503);
        server.join().unwrap();
    }
}

#[test]
fn both_sides_arrive_in_device_order_once() {
    let (scanner, server) = serve(vec![
        create(),
        Reply("GET", NEXT, 200, "", b"%PDF-front".to_vec()),
        Reply("GET", NEXT, 200, "", b"%PDF-back".to_vec()),
        Reply("GET", NEXT, 404, "", vec![]),
        status("ScannerAdfEmpty"),
        Reply("GET", NEXT, 404, "", vec![]),
        status("ScannerAdfEmpty"),
        Reply("GET", NEXT, 404, "", vec![]),
        Reply(
            "GET",
            "/eSCL/ScannerStatus",
            200,
            "",
            b"<ScannerStatus><JobInfo><JobUri>/ScanJobs/one</JobUri><JobState>Completed</JobState></JobInfo></ScannerStatus>".to_vec(),
        ),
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
        Reply("GET", NEXT, 200, "hold for status", first.clone()),
        Reply("GET", NEXT, 200, "Transfer-Encoding: chunked\r\n", chunk),
        Reply("GET", NEXT, 410, "", vec![]),
        Reply(
            "GET",
            "/eSCL/ScannerStatus",
            200,
            "",
            b"<ScannerStatus><JobInfo><JobUri>/ScanJobs/one</JobUri><JobState>Completed</JobState></JobInfo></ScannerStatus>".to_vec(),
        ),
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
    assert!(job.warning.is_none());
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
    let (scanner, server) = serve_with_cancel(
        vec![create(), Reply("GET", NEXT, 200, "hold for cancel", vec![]), Reply("DELETE", JOB, 204, "", vec![])],
        Some(stop.clone()),
    );
    let err = scanner.acquire(&Capabilities::parse(&caps()).unwrap(), duplex(), || stop.load(Ordering::Acquire), |_| {}).unwrap_err();
    assert!(err.contains("cancelled"));
    server.join().unwrap();
}

#[test]
fn polled_feeder_fault_interrupts_the_incomplete_document_and_keeps_the_first() {
    let (scanner, server) = serve(vec![
        create(),
        Reply("GET", NEXT, 200, "", b"%PDF-page".to_vec()),
        Reply("GET", NEXT, 200, "hold for cancel during body", vec![]),
        status("ScannerAdfMispick"),
        Reply("DELETE", "/eSCL/ScanJobs/one", 200, "", vec![]),
    ]);
    let result = scanner.acquire_with_progress(&Capabilities::parse(&caps()).unwrap(), duplex(), || false, |_| {}).unwrap();
    assert_eq!(result.documents, [b"%PDF-page"]);
    assert!(result.warning.unwrap().contains("ScannerAdfMispick"));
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
        Reply(
            "GET",
            "/eSCL/ScannerStatus",
            200,
            "",
            b"<ScannerStatus><JobInfo><JobUri>/ScanJobs/one</JobUri><JobState>Completed</JobState></JobInfo></ScannerStatus>".to_vec(),
        ),
    ]);
    let result = scanner.acquire(&Capabilities::parse(&caps()).unwrap(), duplex(), || false, |_| {}).unwrap();
    assert_eq!(result.documents, [b"%PDF-last"]);
    assert!(result.warning.is_none());
    server.join().unwrap();
}

#[test]
fn affected_brother_feeder_waits_before_asking_for_the_back() {
    let (scanner, server) = serve(vec![
        create(),
        Reply("GET", NEXT, 200, "", b"%PDF-A".to_vec()),
        Reply("GET", NEXT, 200, "after feeder pause", b"%PDF-B".to_vec()),
        Reply("GET", NEXT, 410, "", vec![]),
        Reply(
            "GET",
            "/eSCL/ScannerStatus",
            200,
            "",
            b"<ScannerStatus><JobInfo><JobUri>/ScanJobs/one</JobUri><JobState>Completed</JobState></JobInfo></ScannerStatus>".to_vec(),
        ),
    ]);
    let caps = Capabilities::parse(&caps().replace("Office scanner", "Brother MFC-L2710DW series")).unwrap();
    let scan = scanner.acquire(&caps, duplex(), || false, |_| {}).unwrap();
    server.join().unwrap();
    assert_eq!(scan.documents, [b"%PDF-A", b"%PDF-B"]);
    assert!(scan.warning.is_none());
}
