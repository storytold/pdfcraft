//! `combine` says on stderr which files' pages brought scripts or launch actions (#9785); the
//! actions are kept, and the combine succeeds.

use std::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_pdfcraft-cli");

/// One page with `extra` in its dictionary, and the objects after it (from 4 on).
fn page_pdf(extra: &str, objs: &[&str]) -> Vec<u8> {
    let mut all: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] {extra} >>"),
    ];
    all.extend(objs.iter().map(|o| o.to_string()));
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in all.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", all.len() + 1).as_bytes());
    for o in offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", all.len() + 1).as_bytes());
    out
}

#[test]
fn combine_warns_of_the_scripts_a_file_brought() {
    let dir = std::env::temp_dir().join(format!("pdfcraft-cli-combine-actions-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (plain, scripted, out) = (dir.join("plain.pdf"), dir.join("scripted.pdf"), dir.join("out.pdf"));
    std::fs::write(&plain, page_pdf("", &[])).unwrap();
    std::fs::write(
        &scripted,
        page_pdf(
            "/AA << /O << /S /JavaScript /JS (1;) >> >> /Annots [4 0 R]",
            &["<< /Type /Annot /Subtype /Link /Rect [72 600 300 630] /A << /S /Launch /F (run.exe) >> >>"],
        ),
    )
    .unwrap();
    let run = |inputs: &[&std::path::Path]| {
        let mut args: Vec<&str> = vec!["combine"];
        args.extend(inputs.iter().map(|p| p.to_str().unwrap()));
        args.extend(["--out", out.to_str().unwrap()]);
        Command::new(BIN).args(&args).output().unwrap()
    };

    let quiet = run(&[&plain, &plain]);
    assert!(quiet.status.success(), "{}", String::from_utf8_lossy(&quiet.stderr));
    assert!(!String::from_utf8_lossy(&quiet.stderr).contains("warning"), "{}", String::from_utf8_lossy(&quiet.stderr));

    let warned = run(&[&plain, &scripted]);
    let stderr = String::from_utf8_lossy(&warned.stderr);
    assert!(warned.status.success(), "{stderr}");
    assert!(out.is_file(), "the combine is written: {stderr}");
    let named = |p: &std::path::Path| format!("warning: {}:", p.display());
    let line = stderr.lines().find(|l| l.starts_with(&named(&scripted))).unwrap_or_else(|| panic!("no warning for the scripted file: {stderr}"));
    assert!(line.contains("JavaScript 1") && line.contains("Launch 1"), "{line}");
    assert!(!stderr.contains(&named(&plain)), "{stderr}");

    // Two files of one name in different folders: the warning names the one that brought scripts
    // by the path it was given.
    let (a, b) = (dir.join("a"), dir.join("b"));
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(&b).unwrap();
    let (quiet_report, scripted_report) = (a.join("report.pdf"), b.join("report.pdf"));
    std::fs::copy(&plain, &quiet_report).unwrap();
    std::fs::copy(&scripted, &scripted_report).unwrap();
    let warned = run(&[&quiet_report, &scripted_report]);
    let stderr = String::from_utf8_lossy(&warned.stderr);
    assert!(warned.status.success(), "{stderr}");
    assert!(stderr.lines().any(|l| l.starts_with(&named(&scripted_report))), "the scripted file is named by its path: {stderr}");
    assert!(!stderr.contains(&named(&quiet_report)), "{stderr}");
    let _ = std::fs::remove_dir_all(&dir);
}
