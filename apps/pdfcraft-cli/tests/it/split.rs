//! `split --out-dir DIR` creates DIR when it does not exist yet (#249), and says so when it can't.
//! `--every` must be a positive whole number of pages, checked before the file is opened.
//! A part that can't be written fails the split with every existing output as it was (#1793).
//! A `--before` page the document does not have is refused, and nothing is written.

use std::path::PathBuf;
use std::process::{Command, Output};

const BIN: &str = env!("CARGO_BIN_EXE_pdfcraft-cli");

/// A PDF with `n` empty 200×300 pt pages.
fn fixture(n: usize) -> Vec<u8> {
    let mut objs: Vec<Vec<u8>> = vec![b"<< /Type /Catalog /Pages 2 0 R >>".to_vec()];
    let kids: Vec<String> = (0..n).map(|i| format!("{} 0 R", 3 + i)).collect();
    objs.push(format!("<< /Type /Pages /Kids [{}] /Count {n} /MediaBox [0 0 200 300] >>", kids.join(" ")).into_bytes());
    for _ in 0..n {
        objs.push(b"<< /Type /Page /Parent 2 0 R >>".to_vec());
    }
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(o);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    out
}

/// A fresh directory holding `report.pdf` (3 pages).
fn workdir(test: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("pdfcraft-cli-split-{test}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("report.pdf"), fixture(3)).unwrap();
    d
}

fn split(dir: &std::path::Path, out_dir: &std::path::Path) -> Output {
    Command::new(BIN)
        .args(["split", dir.join("report.pdf").to_str().unwrap(), "--every", "1", "--out-dir", out_dir.to_str().unwrap()])
        .output()
        .unwrap()
}

#[test]
fn a_missing_out_dir_is_created() {
    let dir = workdir("create");
    let parts = dir.join("parts").join("nested");
    let out = split(&dir, &parts);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8_lossy(&out.stdout);
    for n in 1..=3 {
        let part = parts.join(format!("report-p{n}.pdf"));
        assert!(part.is_file(), "{} missing; stdout: {stdout}", part.display());
        assert!(stdout.contains(&format!("report-p{n}.pdf")), "{stdout}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_out_dir_that_cannot_be_created_is_reported_as_such() {
    let dir = workdir("file");
    let not_a_dir = dir.join("parts");
    std::fs::write(&not_a_dir, b"in the way").unwrap();
    let out = split(&dir, &not_a_dir);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("--out-dir") && stderr.contains("parts"), "{stderr}");
    assert!(!stderr.contains("report-p1.pdf"), "the folder is the problem, not the first part: {stderr}");
    assert_eq!(std::fs::read(&not_a_dir).unwrap(), b"in the way");
    let _ = std::fs::remove_dir_all(&dir);
}

/// `--every` must be a positive whole number of pages. `0` parses, but the engine used to
/// clamp it to 1 silently; refused here, before the file is opened, it cannot surprise anyone.
#[test]
fn a_non_positive_or_unparseable_every_is_refused_before_the_file_is_opened() {
    let dir = workdir("every");
    for value in ["0", "abc"] {
        let out_dir = dir.join("parts");
        let out = Command::new(BIN).args(["split", "missing.pdf", "--every", value, "--out-dir", out_dir.to_str().unwrap()]).output().unwrap();
        assert_eq!(out.status.code(), Some(1), "--every {value}");
        assert_eq!(
            out.stderr,
            format!("pdfcraft-cli: bad --every: expected a positive whole number of pages, got {value:?}\n").as_bytes(),
            "--every {value}"
        );
        assert!(!out_dir.exists(), "--every {value}: nothing may be written");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A `--before` page past the last one used to be dropped: the whole document came back as one
/// part and the command reported success. It is refused as `extract --pages` refuses it, alone
/// or beside a cut that exists, and the last page is still a cut.
#[test]
fn a_cut_before_a_page_the_document_does_not_have_is_refused() {
    let dir = workdir("before");
    let before = |pages: &str, out_dir: &std::path::Path| {
        Command::new(BIN)
            .args(["split", dir.join("report.pdf").to_str().unwrap(), "--before", pages, "--out-dir", out_dir.to_str().unwrap()])
            .output()
            .unwrap()
    };
    for (pages, missing) in [("4", "page 4"), ("2,9", "page 9")] {
        let out_dir = dir.join("refused");
        let out = before(pages, &out_dir);
        assert!(!out.status.success(), "--before {pages}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains(missing), "--before {pages}: {stderr}");
        assert!(out.stdout.is_empty(), "--before {pages}: no part is listed when the split fails");
        assert!(!out_dir.exists(), "--before {pages}: nothing may be written");
    }
    let parts = dir.join("parts");
    let out = before("3", &parts);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(parts.join("report-p1-2.pdf").is_file() && parts.join("report-p3.pdf").is_file(), "{}", String::from_utf8_lossy(&out.stdout));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Every part is staged before any replaces an existing file (#1793): a part that can't be
/// written fails the split with the earlier outputs as they were, and no staging file left over.
#[test]
fn a_part_that_cannot_be_written_leaves_every_existing_output_as_it_was() {
    let dir = workdir("blocked");
    let parts = dir.join("parts");
    std::fs::create_dir_all(parts.join("report-p2.pdf")).unwrap();
    std::fs::write(parts.join("report-p1.pdf"), b"PREVIOUS").unwrap();
    let out = split(&dir, &parts);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("report-p2.pdf"), "{stderr}");
    assert!(out.stdout.is_empty(), "no part is listed when the split fails");
    assert_eq!(std::fs::read(parts.join("report-p1.pdf")).unwrap(), b"PREVIOUS", "an earlier output was replaced");
    assert!(!parts.join("report-p3.pdf").exists());
    let mut left: Vec<_> = std::fs::read_dir(&parts).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    left.sort();
    assert_eq!(left, ["report-p1.pdf", "report-p2.pdf"], "no staging file is left behind");
    let _ = std::fs::remove_dir_all(&dir);
}
