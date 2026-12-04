#![cfg(windows)]

use pdfcraft_engine::print::spool;
use std::process::Command;

fn query(args: &[&str]) -> std::process::Output {
    use std::io::Read;
    use std::process::Stdio;
    use std::time::{Duration, Instant};
    let mut child = Command::new(env!("CARGO_BIN_EXE_pdfcraft-cli")).args(args).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let result = (&mut stdout).take(4 << 20).read_to_end(&mut bytes);
        let _ = std::io::copy(&mut stdout, &mut std::io::sink());
        let _ = sender.send(result.map(|_| bytes));
    });
    // The public printers tool still queries drivers directly; a hung driver must fail this test, not hang the suite.
    let deadline = Instant::now() + Duration::from_secs(300);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("printer query exceeded the test deadline: {args:?}");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    std::process::Output {
        status: child.wait().unwrap(),
        stdout: receiver.recv_timeout(deadline.saturating_duration_since(Instant::now())).unwrap().unwrap(),
        stderr: Vec::new(),
    }
}

#[test]
fn printer_worker_only_accepts_read_only_queries() {
    for args in [
        vec!["--craft-printer-query"],
        vec!["--craft-printer-query", "doc_print", "unused.pdf"],
        vec!["--craft-printer-query", "list", "", "unexpected"],
        vec!["--craft-printer-query", "list", "unexpected-printer"],
        vec!["--craft-printer-query", "capabilities", ""],
        vec!["--craft-printer-query", "two-sided", ""],
    ] {
        let output = query(&args);
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
    }
    let output = query(&["--craft-printer-query", "capabilities", "pdfcraft-test: no such printer 🖨"]);
    assert!(output.status.success());
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap(), serde_json::Value::Null);
}

#[test]
fn printer_worker_preserves_available_names_and_default() {
    let worker = query(&["--craft-printer-query", "list", ""]);
    assert!(worker.status.success());
    let queues: Vec<(String, bool)> = serde_json::from_slice(&worker.stdout).unwrap();
    let tool = query(&["run", "printers"]);
    assert!(tool.status.success());
    let answer: serde_json::Value = serde_json::from_slice(&tool.stdout).unwrap();
    let expected: Vec<_> =
        pdfcraft_engine::print::spool::printer_queues().into_iter().map(|p| serde_json::json!({"name": p.name, "default": p.default})).collect();
    let actual: Vec<_> =
        answer["printers"].as_array().unwrap().iter().map(|p| serde_json::json!({"name": p["name"], "default": p["default"]})).collect();
    assert_eq!(actual, expected);
    // Windows can list queues while PdfCraft's required print DLLs are absent.
    if !expected.is_empty() {
        let listed: Vec<_> = queues.into_iter().map(|(name, default)| serde_json::json!({"name": name, "default": default})).collect();
        assert_eq!(listed, expected);
    }
    if let Some(printer) = answer["printers"].as_array().unwrap().iter().find(|p| p["name"] == "Microsoft Print to PDF") {
        let output = query(&["--craft-printer-query", "capabilities", printer["name"].as_str().unwrap()]);
        assert!(output.status.success());
        let caps: Option<spool::query::Capabilities> = serde_json::from_slice(&output.stdout).unwrap();
        // An installed queue need not have a working PrintTicket provider. Preserve its
        // independently reported duplex answer, including unknown rather than false.
        assert_eq!(caps.as_ref().and_then(|c| c.two_sided), printer["two_sided"].as_bool());
        if let Some(caps) = caps {
            assert!(caps.papers.iter().all(|p| p.size.width_pt > 0.0 && p.size.height_pt > 0.0));
            if let Some(paper) = caps.default_paper {
                assert!(paper.width_pt > 0.0 && paper.height_pt > 0.0);
            }
        }
    }
}
