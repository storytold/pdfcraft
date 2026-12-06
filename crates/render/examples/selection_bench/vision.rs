//! Image-level inputs for public layout benchmarks.

use super::{Error, Instant, LayoutProvider, Path, millis, sha256};
use pdfcraft_render::vision::VisionImage;
use std::collections::BTreeSet;

pub(super) fn images(manifest: &Path, provider: &dyn LayoutProvider) -> Result<(), Box<dyn Error>> {
    let source = std::fs::read_to_string(manifest)?;
    let parent = manifest.parent().unwrap_or_else(|| Path::new("."));
    let mut ids = BTreeSet::new();
    for (line, entry) in source.lines().enumerate() {
        let [id, width, height, image] = entry
            .split('\t')
            .collect::<Vec<_>>()
            .try_into()
            .map_err(|_| format!("manifest row {} needs id, width, height and RGB path", line + 1))?;
        if id.is_empty() || !ids.insert(id) {
            return Err(format!("invalid or repeated image ID at row {}", line + 1).into());
        }
        let (width, height) = (width.parse::<u32>()?, height.parse::<u32>()?);
        if !(1..=1200).contains(&width) || !(1..=1200).contains(&height) {
            return Err(format!("image {id} exceeds model dimensions").into());
        }
        let path = parent.join(image);
        let expected = 3 * u64::from(width) * u64::from(height);
        if path.metadata()?.len() != expected {
            return Err(format!("image {id} is not tightly packed RGB").into());
        }
        let rgb = std::fs::read(path)?;
        let start = Instant::now();
        let layout = provider.analyze(VisionImage { width, height, rgb: &rgb })?;
        println!("image\t{id}\t{width}\t{height}\t{}\t{:.3}\t{:?}", sha256(&rgb), millis(start.elapsed()), layout.deformation);
        for (i, region) in layout.regions.iter().enumerate() {
            let [[x0, y0], [x1, y1], [x2, y2], [x3, y3]] = region.quad;
            println!(
                "region\t{id}\t{i}\t{:?}\t{:.7}\t{x0:.4}\t{y0:.4}\t{x1:.4}\t{y1:.4}\t{x2:.4}\t{y2:.4}\t{x3:.4}\t{y3:.4}",
                region.class, region.confidence
            );
        }
        for edge in layout.successors {
            println!("edge\t{id}\t{}\t{}\t{:.7}", edge.from, edge.to, edge.probability);
        }
    }
    if ids.is_empty() {
        return Err("empty image manifest".into());
    }
    Ok(())
}
