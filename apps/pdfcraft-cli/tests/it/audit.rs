//! `audit` reports the rectangles of faux redactions where `doc_audit_redactions` does: in
//! points from the top-left of the page as displayed, after `/Rotate`.

use std::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_pdfcraft-cli");

/// Two US Letter pages with "TOP SECRET" under an opaque `90 688 220 32 re`; the second page is
/// turned a quarter (`/Rotate 90`).
fn fixture() -> Vec<u8> {
    let body = "BT /F1 24 Tf 100 700 Td (TOP SECRET) Tj ET\n0 g\n90 688 220 32 re f";
    fixture_with(body)
}

/// Build upright and quarter-turned Letter pages sharing `body` and a Helvetica resource.
fn fixture_with(body: &str) -> Vec<u8> {
    fixture_with_second_contents(body, "6 0 R")
}

fn fixture_with_second_contents(body: &str, second_contents: &str) -> Vec<u8> {
    pages_with_second_contents(body, 1, second_contents)
}

fn pages(body: &str, unit: u32) -> Vec<u8> {
    pages_with_second_contents(body, unit, "6 0 R")
}

fn pages_with_second_contents(body: &str, unit: u32, second_contents: &str) -> Vec<u8> {
    let objs: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [4 0 R 5 0 R] /Count 2 /MediaBox [0 0 612 792] >>".into(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into(),
        format!("<< /Type /Page /Parent 2 0 R /UserUnit {unit} /Contents 6 0 R /Resources << /Font << /F1 3 0 R >> >> >>"),
        format!("<< /Type /Page /Parent 2 0 R /Rotate 90 /UserUnit {unit} /Contents {second_contents} /Resources << /Font << /F1 3 0 R >> >> >>"),
        format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len()),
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

/// The `rect` of each finding, in page order.
fn rects(report: &serde_json::Value) -> Vec<serde_json::Value> {
    report["findings"].as_array().expect("findings").iter().map(|f| f["rect"].clone()).collect()
}

#[test]
fn audit_rectangles_match_the_tool_in_top_left_points() {
    let dir = std::env::temp_dir().join(format!("pdfcraft-cli-audit-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("faux.pdf"), fixture()).unwrap();

    let out = Command::new(BIN).arg("audit").arg(dir.join("faux.pdf")).output().unwrap();
    assert!(!out.status.success(), "findings must fail the audit");
    let cli: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(cli["count"], 2, "{cli}");
    // Page 1 upright: y measured down from the top of the 792 pt page. Page 2 turned a quarter
    // clockwise: 792 pt wide, and the cover's user-space y becomes its x.
    let expected = [serde_json::json!([90.0, 72.0, 310.0, 104.0]), serde_json::json!([688.0, 90.0, 720.0, 310.0])];
    assert_eq!(rects(&cli), expected, "{cli}");

    // The tool reports the same rectangles.
    let steps = serde_json::json!([
        { "tool": "doc_open", "args": { "path": "faux.pdf" } },
        { "tool": "doc_audit_redactions", "args": { "doc": 1 } },
    ]);
    std::fs::write(dir.join("steps.json"), steps.to_string()).unwrap();
    let out = Command::new(BIN).arg("run").arg("--script").arg(dir.join("steps.json")).arg("--root").arg(&dir).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8_lossy(&out.stdout);
    let tool = serde_json::Deserializer::from_str(&stdout).into_iter::<serde_json::Value>().last().unwrap().unwrap();
    assert_eq!(rects(&tool), rects(&cli), "{tool}");
}

/// CLI and automation report matching inline-image covers on both page rotations, and both
/// surface incomplete image analysis as a failing command rather than a clean audit.
#[test]
fn audit_inline_images_through_cli_and_tool() {
    let dir = std::env::temp_dir().join(format!("pdfcraft-cli-audit-images-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let body = "BT /F1 24 Tf 100 700 Td (TOP SECRET) Tj ET\nq 220 0 0 32 90 688 cm BI /W 1 /H 1 /CS /G /BPC 8 /F /AHx ID 00> EI Q";
    std::fs::write(dir.join("image.pdf"), fixture_with(body)).unwrap();
    let out = Command::new(BIN).arg("audit").arg(dir.join("image.pdf")).output().unwrap();
    assert!(!out.status.success());
    let cli: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(cli["count"], 2, "{cli}");
    assert!(cli["findings"][0]["covered_text"].as_str().unwrap().contains("TOP SECRET"));
    let steps = serde_json::json!([
        {"tool":"doc_open","args":{"path":"image.pdf"}},
        {"tool":"doc_audit_redactions","args":{"doc":1}}
    ]);
    std::fs::write(dir.join("steps.json"), steps.to_string()).unwrap();
    let out = Command::new(BIN).arg("run").arg("--script").arg(dir.join("steps.json")).arg("--root").arg(&dir).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let tool = serde_json::Deserializer::from_slice(&out.stdout).into_iter::<serde_json::Value>().last().unwrap().unwrap();
    assert_eq!(rects(&tool), rects(&cli));
    assert_eq!(tool["count"], 2);
    // Unsupported image analysis must reach both public surfaces as an error.
    let incomplete = format!("{}\n0 g 90 688 220 32 re f", body.replace("/CS /G", "/CS /Unknown"));
    std::fs::write(dir.join("image.pdf"), fixture_with(&incomplete)).unwrap();
    let out = Command::new(BIN).arg("audit").arg(dir.join("image.pdf")).output().unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("image audit incomplete"));
    let partial: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(partial["count"], 2, "{partial}");
    assert_eq!(partial["findings"][0]["covered_text"], "TOP SECRET");
    let out = Command::new(BIN).arg("run").arg("--script").arg(dir.join("steps.json")).arg("--root").arg(&dir).output().unwrap();
    assert!(!out.status.success());
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(error.contains("image audit incomplete") && !error.contains("TOP SECRET"), "{error}");
    let partial = serde_json::Deserializer::from_slice(&out.stdout).into_iter::<serde_json::Value>().last().unwrap().unwrap();
    assert_eq!(partial["count"], 2);
    std::fs::remove_dir_all(dir).unwrap();
}

/// Both CLI entry points carry identical partial findings as output, not diagnostics.
#[test]
fn audit_partial_findings_match_the_tool() {
    let dir = std::env::temp_dir().join(format!("pdfcraft-cli-audit-partial-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("partial.pdf");
    let script = dir.join("steps.json");
    let steps = serde_json::json!([
        {"tool":"doc_open","args":{"path":"partial.pdf"}},
        {"tool":"doc_audit_redactions","args":{"doc":1}}
    ]);
    std::fs::write(&script, steps.to_string()).unwrap();
    let cover = "BT /F1 24 Tf 100 700 Td (TOP SECRET) Tj ET\n0 g 90 688 220 32 re f";
    let inline = format!("{cover}\nq 220 0 0 32 90 688 cm BI /W 1 /H 1 /CS /G /BPC 8 /F [/AHx /DCT] ID 00> EI Q");
    for (bytes, reason, count) in [
        (fixture_with(&inline), "unsupported filter: DCTDecode", 2),
        (fixture_with_second_contents(cover, "[42]"), "unreadable page content entry", 1),
    ] {
        std::fs::write(&path, bytes).unwrap();
        let cli = Command::new(BIN).arg("audit").arg(&path).output().unwrap();
        let tool = Command::new(BIN).arg("run").arg("--script").arg(&script).arg("--root").arg(&dir).output().unwrap();
        assert!(!cli.status.success() && !tool.status.success());
        assert_eq!(cli.status.code(), tool.status.code());
        let cli_error = String::from_utf8_lossy(&cli.stderr);
        let tool_error = String::from_utf8_lossy(&tool.stderr);
        let (_, cli_status) = cli_error.split_once("image audit incomplete: ").expect(&cli_error);
        let (_, tool_status) = tool_error.split_once("image audit incomplete: ").expect(&tool_error);
        assert!(cli_status.contains(reason), "{cli_error}");
        assert_eq!(cli_status.trim(), tool_status.trim());
        let cli_report: serde_json::Value = serde_json::from_slice(&cli.stdout).unwrap();
        assert!(!tool_error.contains("TOP SECRET"), "{tool_error}");
        let tool_report = serde_json::Deserializer::from_slice(&tool.stdout).into_iter::<serde_json::Value>().last().unwrap().unwrap();
        assert_eq!(cli_report["count"], count);
        assert_eq!(cli_report["count"], tool_report["count"]);
        assert_eq!(cli_report["findings"], tool_report["findings"]);
        assert!(cli_report["findings"].as_array().unwrap().iter().all(|finding| finding["covered_text"] == "TOP SECRET"));
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// An extreme but finite cover can overflow at narrowing, at rounding, or only once the
/// page scales it. Both JSON paths must keep the other two edges, also on the turned page.
#[test]
fn audit_reports_finite_rects_for_huge_finite_covers() {
    let dir = std::env::temp_dir().join(format!("pdfcraft-cli-audit-huge-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (name, unit, cover) in [
        ("huge.pdf", 1, "1e100 0 0 1 0 0 cm -10000000000 690 20000000000 30 re f"),
        ("rounding.pdf", 1, "4e36 0 0 1 0 0 cm 0 690 1 30 re f"),
        ("scaled.pdf", 2, "2e36 0 0 1 0 0 cm 0 690 1 30 re f"),
    ] {
        let body = format!("BT /F1 24 Tf 100 700 Td (SAMPLE) Tj ET\n0 g\nq {cover} Q");
        std::fs::write(dir.join(name), pages(&body, unit)).unwrap();
        let out = Command::new(BIN).arg("audit").arg(dir.join(name)).output().unwrap();
        assert!(!out.status.success(), "{name}: findings must fail the audit");
        let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        let u = f64::from(unit);
        let expected = [serde_json::json!([0.0, 72.0 * u, 612.0 * u, 102.0 * u]), serde_json::json!([690.0 * u, 0.0, 720.0 * u, 612.0 * u])];
        assert_eq!(rects(&report), expected, "{name}: {report}");
        let steps = serde_json::json!([
            { "tool": "doc_open", "args": { "path": name } },
            { "tool": "doc_audit_redactions", "args": { "doc": 1 } },
        ]);
        std::fs::write(dir.join("steps.json"), steps.to_string()).unwrap();
        let out = Command::new(BIN).arg("run").arg("--script").arg(dir.join("steps.json")).arg("--root").arg(&dir).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let tool = serde_json::Deserializer::from_slice(&out.stdout).into_iter::<serde_json::Value>().last().unwrap().unwrap();
        assert_eq!(rects(&tool), expected, "{name}: {tool}");
    }
}
