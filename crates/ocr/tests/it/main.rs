/// Measure the peak in its own test process, away from the recognisers and their models.
/// The two page-sized sum tables alone used four times the size of the RGBA input (#10999).
#[cfg(target_os = "linux")]
#[test]
fn binarize_uses_less_than_two_extra_rgba_pages() {
    use pdfcraft_ocr::OcrImage;
    use pdfcraft_ocr::preprocess::{PreprocessOptions, preprocess};

    fn peak_kib() -> usize {
        let status = std::fs::read_to_string("/proc/self/status").unwrap();
        let peak = status.lines().find_map(|line| line.strip_prefix("VmHWM:")).unwrap();
        peak.split_whitespace().next().unwrap().parse().unwrap()
    }

    let (w, h) = (2048, 1536);
    let mut rgba = vec![255; w * h * 4];
    for row in rgba.chunks_exact_mut(w * 4) {
        row[4..7].fill(60);
    }
    let image = OcrImage::new(w as u32, h as u32, rgba).unwrap();
    let before = peak_kib();
    let result = preprocess(image, 300.0, &PreprocessOptions { binarize: true, ..Default::default() }).unwrap();
    let growth = peak_kib().saturating_sub(before);
    assert_eq!(result.image.byte(1.0, 0.0, 0), 0, "the grey stroke was binarized");
    assert!(growth < 2 * result.image.rgba().len() / 1024, "Binarize grew the peak by {growth} KiB");
}
