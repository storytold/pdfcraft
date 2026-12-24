//! `combine` says on stderr which files brought document-level scripts, and which left theirs
//! behind (#8731); the combine succeeds.

use std::path::Path;
use std::process::Command;

/// One page, with `names` in the catalog's `/Names`.
fn pdf(names: &str) -> Vec<u8> {
    let objs = [
        format!("<< /Type /Catalog /Pages 2 0 R /Names << {names} >> >>"),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>".into(),
        "<< /Type /Page /Parent 2 0 R >>".into(),
    ];
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    out
}

#[test]
fn combine_warns_of_the_document_scripts_a_file_brought_or_left_behind() {
    let dir = std::env::temp_dir().join(format!("pdfcraft-cli-combine-scripts-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("a")).unwrap();
    std::fs::create_dir_all(dir.join("b")).unwrap();
    // Two files of one name: the warning tells them apart by their path.
    let (plain, scripted, out) = (dir.join("a/form.pdf"), dir.join("b/form.pdf"), dir.join("out.pdf"));
    // More scripts than a document can run.
    let library = dir.join("library.pdf");
    let scripts: String = (0..2_000).map(|i| format!("(s{i:04}) << /S /JavaScript /JS (1;) >> ")).collect();
    std::fs::write(&library, pdf(&format!("/JavaScript << /Names [{scripts}] >>"))).unwrap();
    std::fs::write(&plain, pdf("")).unwrap();
    std::fs::write(&scripted, pdf("/JavaScript << /Names [(init) << /S /JavaScript /JS (1;) >>] >>")).unwrap();
    let run = |inputs: [&Path; 2]| {
        let done = Command::new(env!("CARGO_BIN_EXE_pdfcraft-cli")).arg("combine").args(inputs).arg("--out").arg(&out).output().unwrap();
        let stderr = String::from_utf8_lossy(&done.stderr).into_owned();
        assert!(done.status.success() && out.is_file(), "{stderr}");
        stderr
    };
    assert!(!run([&plain, &plain]).contains("warning"));
    let mut said = Vec::new();
    for file in [&scripted, &library] {
        let stderr = run([&plain, file]);
        let warnings: Vec<&str> = stderr.lines().filter(|l| l.starts_with("warning:")).collect();
        let path = &*file.to_string_lossy();
        assert!(matches!(warnings[..], [w] if w.contains(path) && w.contains("script")), "{path}: {stderr}");
        said.push(warnings[0].replace(path, ""));
    }
    assert_ne!(said[0].replace("1 ", ""), said[1].replace("2000 ", ""), "scripts left behind are not told as brought");
    let _ = std::fs::remove_dir_all(&dir);
}
