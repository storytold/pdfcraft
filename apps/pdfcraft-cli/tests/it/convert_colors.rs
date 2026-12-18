//! Public CLI tests for `pdfcraft-cli convert-colors` document-level skip reporting and `--ignore-document-profile`.

use std::path::PathBuf;
use std::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_pdfcraft-cli");

fn workdir(test: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("pdfcraft-cli-convert-colors-{test}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn four_component_cmyk_jpeg(w: u16, h: u16, adobe: Option<u8>, sample: [u8; 4]) -> Vec<u8> {
    fn put(bits: &mut Vec<bool>, value: u32, n: u32) {
        bits.extend((0..n).rev().map(|i| value >> i & 1 == 1));
    }
    let mut v = vec![0xFF, 0xD8];
    if let Some(t) = adobe {
        v.extend_from_slice(&[0xFF, 0xEE, 0, 14, b'A', b'd', b'o', b'b', b'e', 0, 100, 0, 0, 0, 0, t]);
    }
    v.extend_from_slice(&[0xFF, 0xDB, 0, 67, 0]);
    v.extend_from_slice(&[1; 64]);
    v.extend_from_slice(&[0xFF, 0xC0, 0, 20, 8]);
    v.extend_from_slice(&h.to_be_bytes());
    v.extend_from_slice(&w.to_be_bytes());
    v.push(4);
    for id in 1..=4 {
        v.extend_from_slice(&[id, 0x11, 0]);
    }
    v.extend_from_slice(&[0xFF, 0xC4, 0, 31, 0x00, 0, 0, 0, 12, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    v.extend(0..12u8);
    v.extend_from_slice(&[0xFF, 0xC4, 0, 20, 0x10, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    v.extend_from_slice(&[0xFF, 0xDA, 0, 14, 4, 1, 0, 2, 0, 3, 0, 4, 0, 0, 63, 0]);
    let mut bits = Vec::new();
    let mut pred = [0i32; 4];
    for _by in 0..h / 8 {
        for _bx in 0..w / 8 {
            for (c, s) in sample.into_iter().enumerate() {
                let dc = (i32::from(s) - 128) * 8;
                let diff = dc - pred[c];
                pred[c] = dc;
                let category = 32 - diff.unsigned_abs().leading_zeros();
                put(&mut bits, category, 4);
                put(&mut bits, if diff < 0 { (diff + (1 << category) - 1) as u32 } else { diff as u32 }, category);
                put(&mut bits, 0, 1);
            }
        }
    }
    bits.resize(bits.len().div_ceil(8) * 8, true);
    for byte in bits.chunks(8).map(|b| b.iter().fold(0u8, |a, &x| a << 1 | u8::from(x))) {
        v.push(byte);
        if byte == 0xFF {
            v.push(0);
        }
    }
    v.extend_from_slice(&[0xFF, 0xD9]);
    v
}

fn build_pdf(objs: &[Vec<u8>]) -> Vec<u8> {
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::with_capacity(objs.len());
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

fn cmyk_jpeg_stream(jpeg: &[u8]) -> Vec<u8> {
    let mut img = format!(
        "<< /Type /XObject /Subtype /Image /Width 8 /Height 8 /ColorSpace /DeviceCMYK /BitsPerComponent 8 /Filter /DCTDecode /Length {} >>\nstream\n",
        jpeg.len()
    )
    .into_bytes();
    img.extend_from_slice(jpeg);
    img.extend_from_slice(b"\nendstream");
    img
}

fn first_image_colorspace(pdf_bytes: &[u8]) -> Vec<u8> {
    let parsed = pdfcraft_cos::Document::open(std::sync::Arc::new(pdf_bytes.to_vec())).unwrap();
    for (_, obj) in parsed.scan_objects() {
        if let pdfcraft_cos::Object::Stream(s) = &*obj
            && s.dict.name(b"Subtype") == Some(b"Image")
        {
            return s.dict.name(b"ColorSpace").unwrap().to_vec();
        }
    }
    panic!("expected at least one image stream");
}

#[test]
fn cli_convert_colors_reports_document_skip_and_supports_override() {
    let dir = workdir("intent");
    let jpeg = four_component_cmyk_jpeg(8, 8, Some(0), [100, 50, 0, 20]);
    let profiled = build_pdf(&[
        b"<< /Type /Catalog /Pages 2 0 R /OutputIntents [<< /Type /OutputIntent /S /ISO_PDFE1 /OutputConditionIdentifier (FOGRA39) >>] >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents 4 0 R /Resources << /XObject << /Im1 5 0 R >> >> >>".to_vec(),
        b"<< /Length 29 >>\nstream\nq 100 0 0 100 0 0 cm /Im1 Do Q\nendstream".to_vec(),
        cmyk_jpeg_stream(&jpeg),
    ]);
    let input = dir.join("profiled.pdf");
    std::fs::write(&input, &profiled).unwrap();

    // 1. Default options on profiled PDF with CMYK JPEG: explicit skip message, image kept CMYK.
    let out_default = dir.join("out_default.pdf");
    let run_default = Command::new(BIN).args(["convert-colors", input.to_str().unwrap(), "--out", out_default.to_str().unwrap()]).output().unwrap();
    assert!(run_default.status.success(), "{}", String::from_utf8_lossy(&run_default.stderr));
    let stdout_default = String::from_utf8_lossy(&run_default.stdout);
    assert!(stdout_default.contains("skipped document:"), "{stdout_default}");
    assert!(stdout_default.contains("OutputIntents"), "{stdout_default}");
    assert!(stdout_default.contains("--ignore-document-profile"), "{stdout_default}");
    assert!(!stdout_default.contains("converted 0 images"), "{stdout_default}");
    assert_eq!(first_image_colorspace(&std::fs::read(&out_default).unwrap()), b"DeviceCMYK");

    // 2. Same profiled PDF with --ignore-document-profile: converts CMYK JPEG to DeviceRGB.
    let out_override = dir.join("out_override.pdf");
    let run_override = Command::new(BIN)
        .args(["convert-colors", input.to_str().unwrap(), "--out", out_override.to_str().unwrap(), "--ignore-document-profile"])
        .output()
        .unwrap();
    assert!(run_override.status.success(), "{}", String::from_utf8_lossy(&run_override.stderr));
    let stdout_override = String::from_utf8_lossy(&run_override.stdout);
    assert!(stdout_override.contains("converted 1 images (skipped 0)"), "{stdout_override}");
    assert_eq!(first_image_colorspace(&std::fs::read(&out_override).unwrap()), b"DeviceRGB");

    // 3. Unprofiled PDF with no CMYK images: prints converted 0 images (skipped 0), not skipped document.
    let empty_pdf = build_pdf(&[
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] >>".to_vec(),
    ]);
    let empty_in = dir.join("empty.pdf");
    let empty_out = dir.join("empty_out.pdf");
    std::fs::write(&empty_in, &empty_pdf).unwrap();
    let run_empty = Command::new(BIN).args(["convert-colors", empty_in.to_str().unwrap(), "--out", empty_out.to_str().unwrap()]).output().unwrap();
    assert!(run_empty.status.success(), "{}", String::from_utf8_lossy(&run_empty.stderr));
    let stdout_empty = String::from_utf8_lossy(&run_empty.stdout);
    assert!(stdout_empty.contains("converted 0 images (skipped 0)"), "{stdout_empty}");
    assert!(!stdout_empty.contains("skipped document"), "{stdout_empty}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cli_convert_colors_reports_default_cmyk_skip_and_rejects_old_flag() {
    let dir = workdir("default-cs");
    let jpeg = four_component_cmyk_jpeg(8, 8, Some(0), [100, 50, 0, 20]);
    let default_cs_pdf = build_pdf(&[
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents 4 0 R /Resources << /ColorSpace << /DefaultCMYK /DeviceCMYK >> /XObject << /Im1 5 0 R >> >> >>".to_vec(),
        b"<< /Length 29 >>\nstream\nq 100 0 0 100 0 0 cm /Im1 Do Q\nendstream".to_vec(),
        cmyk_jpeg_stream(&jpeg),
    ]);
    let input = dir.join("default_cs.pdf");
    let out = dir.join("out.pdf");
    std::fs::write(&input, &default_cs_pdf).unwrap();

    let run = Command::new(BIN).args(["convert-colors", input.to_str().unwrap(), "--out", out.to_str().unwrap()]).output().unwrap();
    assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert!(stdout.contains("skipped document:"), "{stdout}");
    assert!(stdout.contains("/DefaultCMYK"), "{stdout}");
    assert_eq!(first_image_colorspace(&std::fs::read(&out).unwrap()), b"DeviceCMYK");

    // Removed --no-preserve-icc flag is rejected before I/O.
    let bad = Command::new(BIN).args(["convert-colors", "missing.pdf", "--out", "out.pdf", "--no-preserve-icc"]).output().unwrap();
    assert!(!bad.status.success());
    let stderr = String::from_utf8_lossy(&bad.stderr);
    assert!(stderr.contains("unknown option"), "{stderr}");

    let _ = std::fs::remove_dir_all(&dir);
}
