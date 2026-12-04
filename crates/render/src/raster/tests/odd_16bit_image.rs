//! Existing #4565 regressions for odd-length 16-bit image data.

use super::{image_cache_pdf, render_first_page, rgb_at};

/// The width in pixels of the 130 × 70 pt page `image_cache_pdf` makes, rendered at 72 dpi.
const WIDTH: usize = 130;

/// Draws image `/Im` 20 pt square with its top at y 40 of the rendered page, so each of its
/// four rows is 5 px tall: row 0 spans y 40 to 45, row 1 45 to 50, and so on.
const DRAW: &str = "q 20 0 0 20 10 10 cm /Im Do Q";

/// The middle of each of the image's rows, and of its column.
const ROW_Y: [usize; 4] = [42, 47, 52, 57];
const X: usize = 20;

/// The shade of each of the image's four rows when `objects` (5 is `/Im`) are drawn.
fn rows(objects: &[(&str, &[u8])]) -> [&'static str; 4] {
    let page = render_first_page(image_cache_pdf(DRAW, "<< /XObject << /Im 5 0 R >> >>", objects));
    ROW_Y.map(|y| match rgb_at(&page.rgba, WIDTH, X, y) {
        rgb if rgb.iter().all(|&c| c < 64) => "black",
        rgb if rgb.iter().all(|&c| c > 192) => "white",
        _ => "grey",
    })
}

/// A 16-bit image whose data stops halfway through a sample is drawn, the incomplete sample
/// reading as 0 like the padding after it, as an incomplete 1-, 2- or 4-bit sample does (patch
/// 68). Reading the sample's second byte past the end of the data panicked, and the page failed.
#[test]
fn a_16_bit_image_whose_data_ends_mid_sample_is_drawn() {
    let image = "<< /Type /XObject /Subtype /Image /Width 1 /Height 4 /ColorSpace /DeviceGray /BitsPerComponent 16 /Length 5 >>";
    // Black, white, and the first byte of another white sample.
    let objects: [(&str, &[u8]); 1] = [(image, &[0x00, 0x00, 0xff, 0xff, 0xff])];
    assert_eq!(rows(&objects), ["black", "white", "black", "black"]);
}

/// A whole 16-bit image followed by one stray byte (a line end counted in `/Length`) is drawn
/// whole. The stray byte was read as half a sample, and the page failed the same way.
#[test]
fn a_16_bit_image_with_a_stray_byte_after_its_data_is_drawn() {
    let image = "<< /Type /XObject /Subtype /Image /Width 1 /Height 4 /ColorSpace /DeviceGray /BitsPerComponent 16 /Length 9 >>";
    let objects: [(&str, &[u8]); 1] = [(image, &[0x00, 0x00, 0xff, 0xff, 0x00, 0x00, 0xff, 0xff, b'\n'])];
    assert_eq!(rows(&objects), ["black", "white", "black", "white"]);
}

/// A 16-bit image whose only data is half a sample is drawn: the incomplete sample reads as 0
/// and the rest is padded, as a 1-, 2- or 4-bit image with any data at all is drawn. With the
/// half sample dropped, the image had no data left and was left out.
#[test]
fn a_16_bit_image_with_only_half_a_sample_is_drawn() {
    let image = "<< /Type /XObject /Subtype /Image /Width 1 /Height 4 /ColorSpace /DeviceGray /BitsPerComponent 16 /Length 1 >>";
    let objects: [(&str, &[u8]); 1] = [(image, &[0xff])];
    assert_eq!(rows(&objects), ["black"; 4]);
}
