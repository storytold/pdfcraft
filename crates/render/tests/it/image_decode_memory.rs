//! An image that takes the general decode path (not 8 bits a sample, a `/Decode` array or a
//! transfer function) holds no more than its RGB result and one band of samples while it decodes
//! (#7282). A sample depth other than 8 or 16 bits is padded to the declared size, so one byte of
//! data can declare the whole image: 4096 × 4096 five-bit `/DeviceCMYK` samples held at once,
//! as `u16`, again as `f32` and once more as bytes for the CMYK conversion, came to about
//! 500 MiB; at the 2^28-pixel limit the same file allocated about 7 GiB, and a failed allocation
//! ends the process rather than panicking. The lookup path pads a short image the same way, and
//! converts that padded tail a band at a time: held whole as `f32` it was four bytes a pixel,
//! 128 MiB for a 2^25 × 1 image.
//!
//! The peak is measured in a child process of this test binary, which renders the page alone and
//! reports its peak resident size (`VmHWM`, Linux only), so the other tests running in this one
//! do not count.

use std::sync::Arc;

use pdfcraft_render::{PageRenderer, RenderConfig, RenderRequest, RenderedPage, RequestKind};

/// Set in the child process: render the page and print the peak resident size.
#[cfg(target_os = "linux")]
const PROBE: &str = "PDFCRAFT_IMAGE_DECODE_MEMORY_PROBE";
/// The RGB result alone is 48 MiB; the samples held whole came to 128 MiB as `u16`, another
/// 256 MiB as `f32` and 64 MiB as CMYK bytes.
#[cfg(target_os = "linux")]
const PEAK_LIMIT_KIB: u64 = 256 * 1024;

/// An image of `width` × `height` whose dictionary also holds `entries`, and whose stream is
/// `data`.
fn image(width: u32, height: u32, entries: &str, data: &[u8]) -> Vec<u8> {
    let mut image = format!(
        "<< /Type /XObject /Subtype /Image /Width {width} /Height {height} {entries} \
         /Length {} >>\nstream\n",
        data.len()
    )
    .into_bytes();
    image.extend_from_slice(data);
    image.extend_from_slice(b"\nendstream");
    image
}

/// A 200 × 200 page covered by an image of `width` × `height` whose dictionary also holds
/// `entries`, and whose stream is `data`.
fn pdf(width: u32, height: u32, entries: &str, data: &[u8]) -> Vec<u8> {
    pdf_with(image(width, height, entries, data), &[])
}

/// A 200 × 200 page covered by `image`, with `extra` objects numbered from 6.
fn pdf_with(image: Vec<u8>, extra: &[Vec<u8>]) -> Vec<u8> {
    pdf_placed(image, extra, "q 200 0 0 200 0 0 cm /Im Do Q")
}

/// A 200 × 200 page whose content stream is `content`, which draws `image` as `/Im`, with
/// `extra` objects numbered from 6.
fn pdf_placed(image: Vec<u8>, extra: &[Vec<u8>], content: &str) -> Vec<u8> {
    let mut objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R \
           /Resources << /XObject << /Im 5 0 R >> >> >>"
            .to_vec(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()).into_bytes(),
        image,
    ];
    objs.extend_from_slice(extra);
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, body) in objs.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    let size = objs.len() + 1;
    out.extend_from_slice(format!("xref\n0 {size}\n0000000000 65535 f \n").as_bytes());
    for off in offsets {
        out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
    out
}

fn render(bytes: Vec<u8>) -> RenderedPage {
    let page = PageRenderer::new(Arc::new(bytes), RenderConfig::default()).render(RenderRequest {
        page: 0,
        kind: RequestKind::Pixels,
        tile: None,
        scale: 1.0,
        tag: 0,
        preview: false,
    });
    assert!(page.error.is_none(), "{:?}", page.error);
    assert_eq!((page.width, page.height), (200, 200));
    page
}

/// The RGB of the page's pixel at (`x`, `y`).
fn pixel(page: &RenderedPage, x: usize, y: usize) -> [u8; 3] {
    let at = (y * page.width as usize + x) * 4;
    let px = page.rgba.get(at..at + 3).expect("pixel inside the page");
    [px[0], px[1], px[2]]
}

/// The lookup path's padded tail is converted a band at a time too: an image wide enough that
/// the row of padding past its one sample is over a hundred MiB, and one row tall, so every pixel
/// after the first is padding.
#[cfg(target_os = "linux")]
const LOOKUP_PROBE: &str = "PDFCRAFT_IMAGE_LOOKUP_MEMORY_PROBE";
/// The RGB result is 96 MiB; the padded row held whole as `f32` came to another 128 MiB.
#[cfg(target_os = "linux")]
const LOOKUP_PEAK_LIMIT_KIB: u64 = 160 * 1024;
/// The width of the image the lookup probe draws: 2^25 pixels, one byte of samples.
#[cfg(target_os = "linux")]
const LOOKUP_WIDTH: u32 = 1 << 25;

/// This process's peak resident size, in KiB.
#[cfg(target_os = "linux")]
fn peak_kib() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find(|l| l.starts_with("VmHWM:")).unwrap();
    line.split_whitespace().nth(1).unwrap().parse().unwrap()
}

/// The child half of [`a_padded_image_decodes_without_holding_its_samples_whole`]: it runs alone,
/// in its own process. Without the variable it is a plain no-op.
#[cfg(target_os = "linux")]
#[test]
fn stand_in_for_an_image_decode() {
    if std::env::var_os(PROBE).is_none() {
        return;
    }
    // 4096 × 4096 five-bit CMYK from one byte. The inverted `/Decode` makes the zero padding full
    // ink, so a drawn image shows black.
    let page = render(pdf(4096, 4096, "/BitsPerComponent 5 /ColorSpace /DeviceCMYK /Decode [1 0 1 0 1 0 1 0]", &[0]));
    let centre = pixel(&page, 100, 100);
    assert!(centre.iter().all(|c| *c < 64), "the image is drawn: {centre:?}");
    println!("peak-kib={}", peak_kib());
}

#[cfg(target_os = "linux")]
#[test]
fn a_padded_image_decodes_without_holding_its_samples_whole() {
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "image_decode_memory::stand_in_for_an_image_decode", "--nocapture", "--test-threads=1"])
        .env(PROBE, "1")
        .output()
        .expect("run this test's own binary as a child");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "the child failed: {stdout}\n{}", String::from_utf8_lossy(&out.stderr));
    // The harness prints the test's name on the same line, before what the test prints.
    let peak: u64 = stdout
        .split("peak-kib=")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next())
        .unwrap_or_else(|| panic!("the child ran the decode: {stdout}"))
        .parse()
        .unwrap();
    println!("the child's peak resident size: {peak} KiB");
    assert!(peak < PEAK_LIMIT_KIB, "peak resident size {peak} KiB, over {PEAK_LIMIT_KIB} KiB");
}

/// The child half of [`a_padded_lookup_converts_its_tail_in_bands`]: it runs alone, in its own
/// process. Without the variable it is a plain no-op.
#[cfg(target_os = "linux")]
#[test]
fn stand_in_for_a_padded_lookup() {
    if std::env::var_os(LOOKUP_PROBE).is_none() {
        return;
    }
    // 2^25 × 1 gray from one byte, which the lookup table takes (more pixels than its 256
    // entries). `/Decode [0 0.5]` is neither the default nor its inverse, so the fast path is
    // skipped; it maps the zero sample and padding to 0, so the drawn image is black on the white
    // page.
    let page = render(pdf(LOOKUP_WIDTH, 1, "/BitsPerComponent 8 /ColorSpace /DeviceGray /Decode [0 0.5]", &[0]));
    let centre = pixel(&page, 100, 100);
    assert!(centre.iter().all(|c| *c < 64), "the image is drawn: {centre:?}");
    println!("peak-kib={}", peak_kib());
}

#[cfg(target_os = "linux")]
#[test]
fn a_padded_lookup_converts_its_tail_in_bands() {
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "image_decode_memory::stand_in_for_a_padded_lookup", "--nocapture", "--test-threads=1"])
        .env(LOOKUP_PROBE, "1")
        .output()
        .expect("run this test's own binary as a child");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "the child failed: {stdout}\n{}", String::from_utf8_lossy(&out.stderr));
    let peak: u64 = stdout
        .split("peak-kib=")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next())
        .unwrap_or_else(|| panic!("the child ran the decode: {stdout}"))
        .parse()
        .unwrap();
    println!("the child's peak resident size: {peak} KiB");
    assert!(peak < LOOKUP_PEAK_LIMIT_KIB, "peak resident size {peak} KiB, over {LOOKUP_PEAK_LIMIT_KIB} KiB");
}

/// Sixteen-bit data of an odd length reads its last byte as the high byte of a sample whose low
/// byte is zero. Upstream indexed the missing byte and panicked, and the page lost the image.
#[test]
fn sixteen_bit_data_of_an_odd_length_is_drawn() {
    // 2 × 1 gray, inverted: 0xFFFF is black, 0x80 then a missing byte is 0x8000, mid grey.
    let page = render(pdf(2, 1, "/BitsPerComponent 16 /ColorSpace /DeviceGray /Decode [1 0]", &[0xFF, 0xFF, 0x80]));
    assert!(page.warnings.is_empty(), "{:?}", page.warnings);
    assert_eq!(pixel(&page, 50, 100), [0, 0, 0]);
    let grey = pixel(&page, 150, 100);
    assert!(grey.iter().all(|c| (120..=135).contains(c)), "{grey:?}");
}

/// The band conversion of the general path (`rgb_in_bands`) hands over from one band of 65,536
/// pixels to the next without skipping or repeating a sample. The image is 16-bit `/DeviceRGB`
/// (48 bits a pixel, too many for the lookup table, so the lookup does not take it), 100 × 656
/// pixels, with equal channels, drawn one page pixel to an image pixel with its bottom rows on the
/// page. Its last row begins with pixel 65,500, so pixels 65,535, 65,536 and 65,537 are the 36th,
/// 37th and 38th of that row: mid grey, white, then magenta, after black. The magenta one shows a
/// sample lost or repeated at the start of the second band, where all the others are white.
#[test]
fn the_samples_run_on_across_a_band_boundary() {
    const WIDTH: usize = 100;
    const PIXELS: usize = WIDTH * 656;
    const PIXEL_BYTES: usize = 6;
    let mut data = vec![0u8; PIXELS * PIXEL_BYTES];
    // Pixel 65,535: 0x8000 in each channel.
    for channel in 0..3 {
        data[65_535 * PIXEL_BYTES + channel * 2] = 0x80;
    }
    data[65_536 * PIXEL_BYTES..].fill(0xFF); // pixel 65,536 on: 0xFFFF
    data[65_537 * PIXEL_BYTES + 2..][..2].fill(0); // pixel 65,537: no green
    let image = image(WIDTH as u32, 656, "/BitsPerComponent 16 /ColorSpace /DeviceRGB", &data);
    let page = render(pdf_placed(image, &[], "q 100 0 0 656 0 0 cm /Im Do Q"));
    let at = |x| pixel(&page, x, 199);
    assert_eq!(at(34), BLACK);
    assert!(at(35).iter().all(|c| (120..=135).contains(c)), "{:?}", at(35));
    assert_eq!([at(36), at(37), at(38)], [WHITE, [255, 0, 255], WHITE]);
    assert_eq!(at(99), WHITE);
}

// What follows draws as it did before the samples were read one at a time.

const RED: [u8; 3] = [255, 0, 0];
const GREEN: [u8; 3] = [0, 255, 0];
const BLACK: [u8; 3] = [0, 0, 0];
const WHITE: [u8; 3] = [255, 255, 255];

/// A four-bit colour key hides the pixel whose samples all lie in its ranges.
#[test]
fn a_colour_key_hides_the_pixels_it_keys() {
    // Red, then green, four bits a sample: F 0 0 0 F 0. The key matches red only.
    let page = render(pdf(2, 1, "/BitsPerComponent 4 /ColorSpace /DeviceRGB /Mask [15 15 0 0 0 0]", &[0xF0, 0x00, 0xF0]));
    assert_eq!([pixel(&page, 50, 100), pixel(&page, 150, 100)], [WHITE, GREEN]);
}

/// A four-bit image without a key draws both its pixels.
#[test]
fn a_four_bit_image_draws_its_pixels() {
    let page = render(pdf(2, 1, "/BitsPerComponent 4 /ColorSpace /DeviceRGB", &[0xF0, 0x00, 0xF0]));
    assert_eq!([pixel(&page, 50, 100), pixel(&page, 150, 100)], [RED, GREEN]);
}

/// A `/Decode` array shorter than the pixel's samples decodes only the samples it has a range
/// for, and the values it gives are laid out as pixels, the rest padded with zeros.
#[test]
fn a_short_decode_array_keeps_its_layout() {
    // One range, inverted: red's first sample 15 gives 0, green's 0 gives 1. The two values fill
    // the first pixel's red and green.
    let page = render(pdf(2, 1, "/BitsPerComponent 4 /ColorSpace /DeviceRGB /Decode [1 0]", &[0xF0, 0x00, 0xF0]));
    assert_eq!([pixel(&page, 50, 100), pixel(&page, 150, 100)], [GREEN, BLACK]);
}

/// A one-bit image with more pixels than possible values goes through the lookup table.
#[test]
fn a_one_bit_image_draws_through_its_lookup() {
    // 1 0 1, inverted: black, white, black.
    let page = render(pdf(3, 1, "/BitsPerComponent 1 /ColorSpace /DeviceGray /Decode [1 0]", &[0xA0]));
    assert_eq!([pixel(&page, 33, 100), pixel(&page, 100, 100), pixel(&page, 166, 100)], [BLACK, WHITE, BLACK]);
}

/// A four-bit soft mask shows the image where it is opaque and the page where it is clear.
#[test]
fn a_four_bit_soft_mask_shows_and_hides() {
    let mask = image(2, 1, "/BitsPerComponent 4 /ColorSpace /DeviceGray", &[0xF0]);
    let page = render(pdf_with(image(2, 1, "/BitsPerComponent 8 /ColorSpace /DeviceGray /SMask 6 0 R", &[0, 0]), &[mask]));
    assert_eq!([pixel(&page, 50, 100), pixel(&page, 150, 100)], [BLACK, WHITE]);
}
