use serde_json::Value;
use std::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_pdfcraft-cli");

#[test]
fn cli_batch_reports_partial_failure_and_continues_into_subfolders() {
    let dir = std::env::temp_dir().join(format!("pdfcraft-cli-batch-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("input/sub")).unwrap();
    std::fs::write(dir.join("input/0.pdf"), b"broken").unwrap();
    std::fs::write(dir.join("input/sub/page.txt"), "Batch text").unwrap();
    let output = Command::new(BIN)
        .args(["batch", "input", "--root"])
        .arg(&dir)
        .args(["--steps", "convert,optimize", "--out-dir", "out", "--recursive"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["completed"], 1, "{report}");
    assert_eq!(report["failed"], 1);
    let converted = dir.join("out/sub/page.pdf");
    assert!(converted.exists());
    let text = Command::new(BIN).arg("text").arg(converted).output().unwrap();
    assert!(text.status.success());
    assert!(String::from_utf8_lossy(&text.stdout).contains("Batch text"));
    let success = Command::new(BIN).current_dir(&dir).args(["batch", "input/sub", "--steps", "convert", "--out-dir", "other"]).output().unwrap();
    assert!(success.status.success(), "{}", String::from_utf8_lossy(&success.stderr));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn cli_batch_writes_the_log_file_only_when_asked() {
    let dir = std::env::temp_dir().join(format!("pdfcraft-cli-batch-log-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("input")).unwrap();
    std::fs::write(dir.join("input/broken.pdf"), b"broken").unwrap();
    let base = ["batch", "input", "--steps", "optimize", "--out-dir", "out"];

    let plain = Command::new(BIN).current_dir(&dir).args(base).output().unwrap();
    assert!(!plain.status.success());
    assert!(!std::fs::read_dir(&dir).unwrap().flatten().any(|e| e.path().extension().is_some_and(|x| x == "log")));

    let log = dir.join("batch.log");
    let logged = Command::new(BIN).current_dir(&dir).args(base).arg("--log").arg(&log).output().unwrap();
    assert!(!logged.status.success(), "a failed batch still exits with an error");
    let text = std::fs::read_to_string(&log).expect("log file written for a failed batch");
    assert!(text.contains("broken.pdf") && text.contains("error"), "{text}");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn cli_batch_rejects_bad_flags_before_creating_outputs() {
    for args in [
        vec!["batch", "--steps"],
        vec!["batch", "--recursive", "--root"],
        vec!["batch", "--steps", "convert", "--out-dir"],
        vec!["batch", "--steps", "convert", "--steps", "ocr", "--out-dir", "out"],
        vec!["batch", "--unknown"],
    ] {
        let output = Command::new(BIN).args(args).output().unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
    }
}

#[test]
fn cli_batch_log_reports_and_protects_inputs() {
    let dir = std::env::temp_dir().join(format!("pdfcraft-cli-batch-log-regression-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("input")).unwrap();
    std::fs::write(dir.join("input/good.txt"), "Hello world").unwrap();
    std::fs::write(dir.join("input/broken.pdf"), b"broken").unwrap();

    let base = ["batch", "input", "--steps", "convert,optimize", "--out-dir", "out", "--recursive"];

    // Test 1: --log is accepted as a valid option and appears in help
    let help = Command::new(BIN).args(["batch", "--help"]).output().unwrap();
    let help_text = String::from_utf8_lossy(&help.stdout);
    assert!(help_text.contains("--log"), "CLI help should mention --log option: {help_text}");

    // Test 2: Log write failure still prints batch report to stdout
    let bad_log = dir.join("unwritable_dir");
    std::fs::create_dir_all(&bad_log).unwrap();
    let logged = Command::new(BIN).current_dir(&dir).args(base).arg("--log").arg(&bad_log).output().unwrap();
    let stdout = String::from_utf8_lossy(&logged.stdout);
    assert!(
        stdout.contains("completed") || stdout.contains("failed"),
        "Batch report should be printed to stdout even when log write fails: {stdout}"
    );

    // Test 3: Log write doesn't overwrite input files
    let log_as_input = dir.join("input/good.txt");
    let _logged2 = Command::new(BIN).current_dir(&dir).args(base).arg("--log").arg(&log_as_input).output().unwrap();
    let content = std::fs::read_to_string(&log_as_input).unwrap();
    assert_eq!(content, "Hello world", "Input file should not be overwritten by log: {content}");

    // Test 4: Dry-run log entries include planned output paths. A fresh output folder keeps the
    // planned names clear of the files the real runs above wrote into `out`.
    let log_file = dir.join("dryrun.log");
    let dry_args = ["batch", "input", "--steps", "convert,optimize", "--out-dir", "preview", "--recursive"];
    let _dry_run = Command::new(BIN).current_dir(&dir).args(dry_args).arg("--log").arg(&log_file).arg("--dry-run").output().unwrap();
    let log_text = std::fs::read_to_string(&log_file).expect("log file written for dry-run");
    assert!(log_text.contains("planned") && log_text.contains("preview/good.pdf"), "Dry-run log should include planned output paths: {log_text}");

    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn cli_batch_log_rejects_planned_output_paths() {
    let dir = std::env::temp_dir().join(format!("pdfcraft-cli-batch-log-regression2-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("input")).unwrap();
    std::fs::write(dir.join("input/good.txt"), "Hello world").unwrap();
    std::fs::create_dir_all(dir.join("out")).unwrap();

    let base = ["batch", "input", "--steps", "convert", "--out-dir", "out", "--dry-run"];

    let planned_log = dir.join("out").join("good.pdf");
    let output = Command::new(BIN).current_dir(&dir).args(base).arg("--log").arg(&planned_log).output().unwrap();
    assert!(
        !output.status.success(),
        "a log destination matching a planned dry-run output should be rejected: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!planned_log.exists(), "a rejected log destination must not be created: {}", planned_log.display());

    let aliased_log = dir.join("out").join("..").join("out").join("good.pdf");
    let output = Command::new(BIN).current_dir(&dir).args(base).arg("--log").arg(&aliased_log).output().unwrap();
    assert!(
        !output.status.success(),
        "an aliased log destination matching a planned dry-run output should be rejected: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!planned_log.exists(), "an aliased rejected log destination must not be created: {}", planned_log.display());

    let unrelated_log = dir.join("dryrun.log");
    let output = Command::new(BIN).current_dir(&dir).args(base).arg("--log").arg(&unrelated_log).output().unwrap();
    assert!(output.status.success(), "an unrelated log destination should remain valid: {}", String::from_utf8_lossy(&output.stderr));
    assert!(unrelated_log.exists(), "an unrelated log should be written");

    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn cli_batch_log_rejects_a_directory_and_survives_stdout_closure() {
    let dir = std::env::temp_dir().join(format!("pdfcraft-cli-batch-log-regression3-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("input")).unwrap();
    std::fs::write(dir.join("input/good.txt"), "Hello world").unwrap();

    let bad_log = dir.join("log_dir");
    std::fs::create_dir_all(&bad_log).unwrap();

    let output = Command::new(BIN)
        .current_dir(&dir)
        .args(["batch", "input", "--steps", "convert", "--out-dir", "out", "--log"])
        .arg(&bad_log)
        .output()
        .unwrap();
    assert!(!output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));

    let mut child = Command::new(BIN)
        .current_dir(&dir)
        .args(["batch", "input", "--steps", "convert", "--out-dir", "out", "--log"])
        .arg(&bad_log)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdout.take());
    let output = child.wait_with_output().unwrap();
    assert!(!output.status.success(), "a failed --log write must survive stdout closure: {}", String::from_utf8_lossy(&output.stderr));

    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn cli_batch_log_accepts_a_case_distinct_path() {
    let dir = std::env::temp_dir().join(format!("pdfcraft-cli-batch-log-case-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("input")).unwrap();
    std::fs::write(dir.join("input/good.txt"), "Hello world").unwrap();
    std::fs::create_dir_all(dir.join("out")).unwrap();

    let base = ["batch", "input", "--steps", "convert", "--out-dir", "out", "--dry-run"];

    // The exact planned output stays protected, so the same-file guard is not weakened.
    let planned = dir.join("out").join("good.pdf");
    let rejected = Command::new(BIN).current_dir(&dir).args(base).arg("--log").arg(&planned).output().unwrap();
    assert!(!rejected.status.success(), "the exact planned output must still be rejected: {}", String::from_utf8_lossy(&rejected.stderr));
    assert!(!planned.exists(), "a rejected log destination must not be created: {}", planned.display());

    // A dry run publishes nothing, so a log name differing only by case collides with no file the
    // batch read or wrote and must be accepted. Comparing lowercased paths rejects it instead.
    let case_distinct = dir.join("out").join("GOOD.pdf");
    let accepted = Command::new(BIN).current_dir(&dir).args(base).arg("--log").arg(&case_distinct).output().unwrap();
    assert!(accepted.status.success(), "a case-distinct log destination should be accepted: {}", String::from_utf8_lossy(&accepted.stderr));
    assert!(case_distinct.exists(), "an accepted log should be written: {}", case_distinct.display());

    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn cli_batch_log_cannot_escape_root() {
    let dir = std::env::temp_dir().join(format!("pdfcraft-cli-batch-log-root-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("input")).unwrap();
    std::fs::write(dir.join("input/good.txt"), "Hello world").unwrap();

    // A relative path that climbs out of --root must be rejected and create nothing outside it.
    let relative_name = format!("pdfcraft-cli-batch-escape-{}.log", std::process::id());
    let escaped = dir.parent().unwrap().join(&relative_name);
    let _ = std::fs::remove_file(&escaped);
    let output = Command::new(BIN)
        .current_dir(&dir)
        .args(["batch", "input", "--steps", "convert", "--out-dir", "out", "--root"])
        .arg(&dir)
        .arg("--log")
        .arg(format!("../{relative_name}"))
        .output()
        .unwrap();
    assert!(!output.status.success(), "a --log path escaping --root must be rejected: {}", String::from_utf8_lossy(&output.stderr));
    assert!(!escaped.exists(), "a rejected escaping log must not be created: {}", escaped.display());

    // An absolute path outside --root must be rejected too.
    let absolute = std::env::temp_dir().join(format!("pdfcraft-cli-batch-absolute-{}.log", std::process::id()));
    let _ = std::fs::remove_file(&absolute);
    let output = Command::new(BIN)
        .current_dir(&dir)
        .args(["batch", "input", "--steps", "convert", "--out-dir", "out", "--root"])
        .arg(&dir)
        .arg("--log")
        .arg(&absolute)
        .output()
        .unwrap();
    assert!(!output.status.success(), "an out-of-root --log path must be rejected: {}", String::from_utf8_lossy(&output.stderr));
    assert!(!absolute.exists(), "a rejected out-of-root log must not be created: {}", absolute.display());

    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn hot_folder_pass_skips_recent_and_already_published_inputs() {
    use std::fs::{FileTimes, OpenOptions};
    use std::time::{Duration, SystemTime};

    let run_id = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_nanos();
    let dir = std::env::temp_dir().join(format!("pdfcraft-cli-hot-folder-{}-{run_id}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    std::fs::create_dir(dir.join("in")).unwrap();
    let input = dir.join("in/scan.txt");
    std::fs::write(&input, "Hot folder source text").unwrap();
    let file = OpenOptions::new().write(true).open(&input).unwrap();
    let pass = || {
        let output = Command::new(BIN)
            .args(["batch", "in", "--root"])
            .arg(&dir)
            .args(["--hot-folder", "--steps", "convert", "--out-dir", "out"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        serde_json::from_slice::<Value>(&output.stdout).unwrap()
    };
    file.set_times(FileTimes::new().set_modified(SystemTime::now() + Duration::from_secs(60))).unwrap();
    let recent = pass();
    assert_eq!(recent["files"][0]["reason"], "input is still settling", "{recent}");
    assert!(!dir.join("out").exists());

    file.set_times(FileTimes::new().set_modified(SystemTime::now() - Duration::from_secs(60))).unwrap();
    drop(file);
    let first = pass();
    assert_eq!(first["completed"], 1, "{first}");
    let target = dir.join("out/scan.txt.pdf");
    let original_output = std::fs::read(&target).unwrap();
    let text = Command::new(BIN).arg("text").arg(&target).output().unwrap();
    assert!(text.status.success());
    assert!(String::from_utf8_lossy(&text.stdout).contains("Hot folder source text"));
    let second = pass();
    assert_eq!(second["files"][0]["reason"], "output already exists", "{second}");
    assert_eq!(std::fs::read(&target).unwrap(), original_output);
    assert_eq!(std::fs::read_dir(dir.join("out")).unwrap().count(), 1);
    assert_eq!(std::fs::read_to_string(input).unwrap(), "Hot folder source text");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn hot_folder_log_protects_skipped_outputs_and_allows_unrelated_logs() {
    use std::fs::{FileTimes, OpenOptions};
    use std::time::{Duration, SystemTime};

    let run_id = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_nanos();
    let dir = std::env::temp_dir().join(format!("pdfcraft-cli-hot-folder-log-{}-{run_id}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    std::fs::create_dir(dir.join("in")).unwrap();
    let input = dir.join("in/scan.txt");
    std::fs::write(&input, "Hot folder source text").unwrap();

    // Settling input: destination does not exist yet, and --log must not occupy it.
    let file = OpenOptions::new().write(true).open(&input).unwrap();
    file.set_times(FileTimes::new().set_modified(SystemTime::now() + Duration::from_secs(60))).unwrap();
    let target = dir.join("out/scan.txt.pdf");
    let settling_blocked = Command::new(BIN)
        .args(["batch", "in", "--root"])
        .arg(&dir)
        .args(["--hot-folder", "--steps", "convert", "--out-dir", "out", "--log", "out/scan.txt.pdf"])
        .output()
        .unwrap();
    assert!(!settling_blocked.status.success(), "{}", String::from_utf8_lossy(&settling_blocked.stderr));
    assert!(!target.exists(), "a rejected log must not create a settling hot-folder destination");

    // Settle and publish the PDF.
    file.set_times(FileTimes::new().set_modified(SystemTime::now() - Duration::from_secs(60))).unwrap();
    drop(file);
    let published = Command::new(BIN)
        .args(["batch", "in", "--root"])
        .arg(&dir)
        .args(["--hot-folder", "--steps", "convert", "--out-dir", "out"])
        .output()
        .unwrap();
    assert!(published.status.success(), "{}", String::from_utf8_lossy(&published.stderr));
    let original_output = std::fs::read(&target).unwrap();

    // Repeat pass with --log pointing at the skipped destination: must refuse and preserve the PDF.
    let blocked = Command::new(BIN)
        .args(["batch", "in", "--root"])
        .arg(&dir)
        .args(["--hot-folder", "--steps", "convert", "--out-dir", "out", "--log", "out/scan.txt.pdf"])
        .output()
        .unwrap();
    assert!(!blocked.status.success(), "{}", String::from_utf8_lossy(&blocked.stderr));
    assert_eq!(std::fs::read(&target).unwrap(), original_output, "existing hot-folder output must not be overwritten by --log");

    // Unrelated log path on the same skipped pass must still succeed.
    let log_path = dir.join("hot-folder.log");
    let allowed = Command::new(BIN)
        .args(["batch", "in", "--root"])
        .arg(&dir)
        .args(["--hot-folder", "--steps", "convert", "--out-dir", "out", "--log", "hot-folder.log"])
        .output()
        .unwrap();
    assert!(allowed.status.success(), "{}", String::from_utf8_lossy(&allowed.stderr));
    let log_text = std::fs::read_to_string(&log_path).expect("unrelated log file should be written");
    assert!(log_text.contains("output already exists"), "{log_text}");
    assert_eq!(std::fs::read(&target).unwrap(), original_output);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn hot_folder_log_protects_errored_outputs_and_allows_unrelated_logs() {
    use std::fs::{FileTimes, OpenOptions};
    use std::time::{Duration, SystemTime};

    let run_id = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_nanos();
    let dir = std::env::temp_dir().join(format!("pdfcraft-cli-hot-folder-err-log-{}-{run_id}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    std::fs::create_dir(dir.join("in")).unwrap();
    let input = dir.join("in/broken.pdf");
    std::fs::write(&input, b"broken").unwrap();
    OpenOptions::new()
        .write(true)
        .open(&input)
        .unwrap()
        .set_times(FileTimes::new().set_modified(SystemTime::now() - Duration::from_secs(60)))
        .unwrap();

    let target = dir.join("out/broken.pdf.pdf");
    let blocked = Command::new(BIN)
        .args(["batch", "in", "--root"])
        .arg(&dir)
        .args(["--hot-folder", "--steps", "optimize", "--out-dir", "out", "--log", "out/broken.pdf.pdf"])
        .output()
        .unwrap();
    assert!(!blocked.status.success(), "{}", String::from_utf8_lossy(&blocked.stderr));
    assert!(!target.exists(), "a rejected log must not occupy an errored hot-folder destination");
    let report: Value = serde_json::from_slice(&blocked.stdout).unwrap();
    assert_eq!(report["files"][0]["status"], "error", "{report}");
    assert!(report["files"][0]["output"].as_str().is_some_and(|p| p.ends_with("broken.pdf.pdf")), "{report}");

    let log_path = dir.join("error.log");
    let allowed = Command::new(BIN)
        .args(["batch", "in", "--root"])
        .arg(&dir)
        .args(["--hot-folder", "--steps", "optimize", "--out-dir", "out", "--log", "error.log"])
        .output()
        .unwrap();
    assert!(!allowed.status.success(), "a failed batch still exits nonzero");
    let log_text = std::fs::read_to_string(&log_path).expect("unrelated log file should be written");
    assert!(log_text.contains("broken.pdf") && log_text.contains("error"), "{log_text}");
    assert!(!target.exists());
    std::fs::remove_dir_all(dir).unwrap();
}
