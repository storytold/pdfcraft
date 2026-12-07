//! Screenshot comparison against a baseline.
//!
//! Tolerance: a pixel differs when any of its channels (R, G, B, A) differs by more than
//! [`CHANNEL_TOLERANCE`]; a screenshot matches when at most [`MAX_DIFFERENT`] of its pixels differ
//! and the sizes are equal. That absorbs antialiasing and GPU rounding, not a moved widget.

use std::path::Path;

use anyhow::{Context, Result, bail};

/// Largest per-channel difference (0-255) that still counts as the same pixel.
pub const CHANNEL_TOLERANCE: u8 = 8;
/// Largest share of differing pixels a matching screenshot may have.
pub const MAX_DIFFERENT: f64 = 0.002;

/// An RGBA image.
pub struct Rgba {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

pub fn read_png(path: &Path) -> Result<Rgba> {
    let file = std::fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut decoder = png::Decoder::new(std::io::BufReader::new(file));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().with_context(|| format!("reading {}", path.display()))?;
    let (width, height) = (reader.info().width, reader.info().height);
    if u64::from(width) * u64::from(height) > 64 * 1024 * 1024 {
        bail!("{} is {width}x{height}: too large to compare", path.display());
    }
    let mut buf = vec![0; reader.output_buffer_size().context("image size")?];
    let frame = reader.next_frame(&mut buf).with_context(|| format!("decoding {}", path.display()))?;
    let data = &buf[..frame.buffer_size()];
    let pixels = match frame.color_type {
        png::ColorType::Rgba => data.to_vec(),
        png::ColorType::Rgb => data.as_chunks::<3>().0.iter().flat_map(|[r, g, b]| [*r, *g, *b, 255]).collect(),
        png::ColorType::GrayscaleAlpha => data.as_chunks::<2>().0.iter().flat_map(|[g, a]| [*g, *g, *g, *a]).collect(),
        png::ColorType::Grayscale => data.iter().flat_map(|g| [*g, *g, *g, 255]).collect(),
        png::ColorType::Indexed => bail!("{}: indexed colour after expansion", path.display()),
    };
    Ok(Rgba { width, height, pixels })
}

pub fn write_png(path: &Path, img: &Rgba) -> Result<()> {
    let file = std::fs::File::create(path).with_context(|| format!("writing {}", path.display()))?;
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), img.width, img.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header()?.write_image_data(&img.pixels)?;
    Ok(())
}

/// How two screenshots compare.
#[derive(Debug, PartialEq)]
pub struct Comparison {
    pub same_size: bool,
    pub different: u64,
    pub total: u64,
}

impl Comparison {
    pub fn ratio(&self) -> f64 {
        if self.total == 0 { 1.0 } else { self.different as f64 / self.total as f64 }
    }

    pub fn matches(&self) -> bool {
        self.same_size && self.ratio() <= MAX_DIFFERENT
    }
}

/// Compare `now` with `baseline`; with `diff`, also an image of `now` faded with the differing
/// pixels in red.
pub fn compare(now: &Rgba, baseline: &Rgba, diff: Option<&mut Rgba>) -> Comparison {
    if (now.width, now.height) != (baseline.width, baseline.height) {
        return Comparison {
            same_size: false,
            different: u64::from(now.width) * u64::from(now.height),
            total: u64::from(now.width) * u64::from(now.height),
        };
    }
    let mut different = 0;
    let mut marks = diff.map(|d| {
        *d = Rgba { width: now.width, height: now.height, pixels: now.pixels.iter().map(|c| 128 + c / 2).collect() };
        d
    });
    for (i, (a, b)) in now.pixels.as_chunks::<4>().0.iter().zip(baseline.pixels.as_chunks::<4>().0).enumerate() {
        if a.iter().zip(b).any(|(x, y)| x.abs_diff(*y) > CHANNEL_TOLERANCE) {
            different += 1;
            if let Some(d) = marks.as_deref_mut()
                && let Some(px) = d.pixels.get_mut(i * 4..i * 4 + 4)
            {
                px.copy_from_slice(&[255, 0, 0, 255]);
            }
        }
    }
    Comparison { same_size: true, different, total: (now.pixels.len() / 4) as u64 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(w: u32, h: u32, c: [u8; 4]) -> Rgba {
        Rgba { width: w, height: h, pixels: (0..w * h).flat_map(|_| c).collect() }
    }

    #[test]
    fn small_differences_match_and_moved_widgets_do_not() {
        let base = solid(100, 100, [200, 200, 200, 255]);
        // Every pixel off by the tolerance: still the same.
        assert!(compare(&solid(100, 100, [208, 192, 200, 255]), &base, None).matches());
        // 20 of 10,000 pixels (0.2 %) clearly different: still within the budget.
        let mut few = solid(100, 100, [200, 200, 200, 255]);
        for p in few.pixels.as_chunks_mut::<4>().0.iter_mut().take(20) {
            p.copy_from_slice(&[0, 0, 0, 255]);
        }
        assert!(compare(&few, &base, None).matches());
        // 21 is over it.
        let mut more = solid(100, 100, [200, 200, 200, 255]);
        for p in more.pixels.as_chunks_mut::<4>().0.iter_mut().take(21) {
            p.copy_from_slice(&[0, 0, 0, 255]);
        }
        let mut diff = solid(1, 1, [0; 4]);
        let c = compare(&more, &base, Some(&mut diff));
        assert!(!c.matches());
        assert_eq!(c.different, 21);
        assert_eq!(&diff.pixels[..4], &[255, 0, 0, 255]);
        assert!(!compare(&solid(100, 99, [200, 200, 200, 255]), &base, None).matches());
    }

    #[test]
    fn png_round_trips() {
        let dir = std::env::temp_dir().join(format!("xtask-ui-check-png-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let img = solid(3, 2, [1, 2, 3, 4]);
        write_png(&dir.join("a.png"), &img).unwrap();
        let back = read_png(&dir.join("a.png")).unwrap();
        assert_eq!((back.width, back.height, back.pixels), (3, 2, img.pixels));
        std::fs::write(dir.join("bad.png"), b"not a png").unwrap();
        assert!(read_png(&dir.join("bad.png")).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
