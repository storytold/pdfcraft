//! Pinned PP-DocLayoutV4 export. The publisher's inference.yml defines the input resize and
//! class map. The model postprocess exports geometry in source raster pixels.

use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::sync::{Arc, Mutex};

use rten::{Model, NodeId, RunOptions, ThreadPool, Value};
use sha2::{Digest, Sha256};

use super::{LayoutClass, LayoutProvider, MAX_REGIONS, VisionError, VisionImage, VisionLayout, VisionRegion, raster_pixels, reading_order};

const MODEL_SHA256: [u8; 32] = [
    0x88, 0x72, 0x90, 0x81, 0xd0, 0x54, 0x08, 0xc7, 0x43, 0x5a, 0x0c, 0x87, 0x66, 0xdc, 0x62, 0xf0, 0x3d, 0x65, 0x57, 0x67, 0xcc, 0xa2, 0x20, 0xba,
    0xe0, 0x07, 0x42, 0xe7, 0xa0, 0xcd, 0xf4, 0x9a,
];
const MODEL_BYTES: usize = 136_864_450;
const EDGE: usize = 800;
const FIELDS_PER_DETECTION: usize = 10;
const MIN_CONFIDENCE: f32 = 0.5;

/// The supported PP-DocLayoutV4 model in a local RTen session. Keep one session per process
/// and share it across background jobs. One inference at a time bounds scratch memory.
pub struct PpDocLayoutV4 {
    model: Model,
    input: [NodeId; 3],
    output: [NodeId; 6],
    thread_pool: Arc<ThreadPool>,
    active: Mutex<()>,
}

impl PpDocLayoutV4 {
    /// Load only the pinned release. Check the exact bytes before passing the model to RTen.
    /// This does filesystem and model initialization work and belongs on a background worker.
    pub fn load(path: &Path) -> Result<Self, VisionError> {
        let mut timer = crate::raster::SelectionTimer::start();
        if !path.metadata()?.is_file() {
            return Err(VisionError::Integrity);
        }
        let file = File::open(path)?;
        let metadata = file.metadata()?;
        if !metadata.is_file() || metadata.len() != MODEL_BYTES as u64 {
            return Err(VisionError::Integrity);
        }
        let mut bytes = Vec::with_capacity(MODEL_BYTES + 1);
        file.take(MODEL_BYTES as u64 + 1).read_to_end(&mut bytes)?;
        timer.phase("model-read");
        if bytes.len() != MODEL_BYTES || Sha256::digest(&bytes).as_slice() != MODEL_SHA256 {
            return Err(VisionError::Integrity);
        }
        timer.phase("model-sha256");
        let model = Model::load(bytes).map_err(runtime_error)?;
        let input = [
            model.node_id("im_shape").map_err(runtime_error)?,
            model.node_id("image").map_err(runtime_error)?,
            model.node_id("scale_factor").map_err(runtime_error)?,
        ];
        let output = [
            model.node_id("fetch_name_0").map_err(runtime_error)?,
            model.node_id("fetch_name_1").map_err(runtime_error)?,
            model.node_id("fetch_name_2").map_err(runtime_error)?,
            model.node_id("fetch_name_3").map_err(runtime_error)?,
            model.node_id("fetch_name_4").map_err(runtime_error)?,
            model.node_id("fetch_name_5").map_err(runtime_error)?,
        ];
        let threads = std::thread::available_parallelism().map_or(1, |count| count.get().min(4));
        let thread_pool = Arc::new(ThreadPool::with_num_threads(threads));
        timer.phase("rten-load");
        Ok(Self { model, input, output, thread_pool, active: Mutex::new(()) })
    }
}

impl LayoutProvider for PpDocLayoutV4 {
    fn revision(&self) -> &'static str {
        "70eac53301e3c064b848e7c9ec89b30a6f8d65ff+d2ro-1"
    }

    fn detect(&self, image: VisionImage<'_>) -> Result<Vec<VisionRegion>, VisionError> {
        Ok(self.analyze(image)?.regions)
    }

    fn analyze(&self, image: VisionImage<'_>) -> Result<VisionLayout, VisionError> {
        let pixels = raster_pixels(image.width, image.height)?;
        if image.rgb.len() != 3 * pixels {
            return Err(VisionError::Raster);
        }
        let _active = self.active.try_lock().map_err(|_| VisionError::Busy)?;
        let mut timer = crate::raster::SelectionTimer::start();
        let pixels = resize_rgb(&image);
        timer.phase("image-preprocess");
        let im_shape = Value::from_shape([1, 2], vec![EDGE as f32; 2]).map_err(runtime_error)?;
        let scale = Value::from_shape([1, 2], vec![EDGE as f32 / image.height as f32, EDGE as f32 / image.width as f32]).map_err(runtime_error)?;
        let tensor = Value::from_shape([1, 3, EDGE, EDGE], pixels).map_err(runtime_error)?;
        timer.phase("input-tensor-wrap");
        let [boxes, count, queries, relative, successor, deform] = self
            .model
            .run_n(
                self.input.into_iter().zip([im_shape.into(), tensor.into(), scale.into()]).collect(),
                self.output,
                Some(RunOptions::default().with_thread_pool(Some(self.thread_pool.clone()))),
            )
            .map_err(runtime_error)?;
        timer.phase("rten-inference");
        let ([rows, fields], boxes) = boxes.into_shape_vec::<f32, 2>().map_err(|_| VisionError::Output)?;
        let ([count_shape], count) = count.into_shape_vec::<i32, 1>().map_err(|_| VisionError::Output)?;
        // RTen represents integral ONNX tensors as i32. Query IDs are in 0..300.
        let (query_shape, queries) = queries.into_shape_vec::<i32, 2>().map_err(|_| VisionError::Output)?;
        let (relative_shape, relative) = relative.into_shape_vec::<f32, 3>().map_err(|_| VisionError::Output)?;
        let (successor_shape, successor) = successor.into_shape_vec::<f32, 3>().map_err(|_| VisionError::Output)?;
        let (deform_shape, deform) = deform.into_shape_vec::<f32, 2>().map_err(|_| VisionError::Output)?;
        if rows != MAX_REGIONS
            || fields != FIELDS_PER_DETECTION
            || count_shape != 1
            || count.as_slice() != [MAX_REGIONS as i32]
            || query_shape != [1, rows]
            || relative_shape != [1, MAX_REGIONS, MAX_REGIONS]
            || successor_shape != relative_shape
            || deform_shape != [1, 5]
        {
            return Err(VisionError::Output);
        }
        let deformation: [f32; 5] = deform.try_into().map_err(|_| VisionError::Output)?;
        if !deformation.iter().all(|n| n.is_finite()) {
            return Err(VisionError::Output);
        }
        let mut selected: [Option<usize>; MAX_REGIONS] = [None; MAX_REGIONS];
        let mut regions: Vec<VisionRegion> = Vec::new();
        let mut ids = Vec::new();
        for (row, query) in boxes.as_chunks::<FIELDS_PER_DETECTION>().0.iter().zip(queries) {
            let query = usize::try_from(query).map_err(|_| VisionError::Output)?;
            let slot = selected.get_mut(query).ok_or(VisionError::Output)?;
            let Some(region) = detection(row, image.width, image.height) else { continue };
            // Multiple labels can be proposed for the same query. Keep the highest-confidence
            // valid one so query-level relations have a single endpoint.
            if let Some(index) = *slot {
                if region.confidence > regions[index].confidence {
                    regions[index] = region;
                }
            } else {
                *slot = Some(regions.len());
                regions.push(region);
                ids.push(query);
            }
        }
        timer.phase("detector-postprocess");
        let (order, successors) = reading_order::decode(&ids, &relative, &successor)?;
        let mut detected: Vec<_> = regions.into_iter().map(Some).collect();
        let regions = order.into_iter().filter_map(|i| detected[i].take()).collect();
        timer.phase("d2ro-decode");
        Ok(VisionLayout { regions, successors, deformation: Some(deformation), tables: Vec::new() })
    }
}

fn runtime_error(error: impl std::fmt::Display) -> VisionError {
    VisionError::Runtime(error.to_string())
}

fn detection(row: &[f32; FIELDS_PER_DETECTION], width: u32, height: u32) -> Option<VisionRegion> {
    let &[label, confidence, x0, y0, x1, y1, x2, y2, x3, y3] = row;
    if !(MIN_CONFIDENCE..=1.0).contains(&confidence) || !(0.0..LayoutClass::ALL.len() as f32).contains(&label) || label.fract() != 0.0 {
        return None;
    }
    let quad = [[x0, y0], [x1, y1], [x2, y2], [x3, y3]];
    let width = width as f32;
    let height = height as f32;
    // A trained box may straddle a page edge. Keep its polygon, but discard extreme coordinates.
    if quad.iter().any(|[x, y]| !(-width..=2.0 * width).contains(x) || !(-height..=2.0 * height).contains(y)) {
        return None;
    }
    let turns = std::array::from_fn::<_, 4, _>(|index| {
        let [ax, ay] = quad[index];
        let [bx, by] = quad[(index + 1) % 4];
        let [cx, cy] = quad[(index + 2) % 4];
        (bx - ax) * (cy - by) - (by - ay) * (cx - bx)
    });
    if !turns.iter().all(|turn| *turn > 0.0) && !turns.iter().all(|turn| *turn < 0.0) {
        return None;
    }
    Some(VisionRegion { class: *LayoutClass::ALL.get(label as usize)?, confidence, quad })
}

/// The export uses an 800×800 bicubic resize, regardless of the raster's aspect ratio.
/// Apply separable cubic interpolation with the OpenCV cubic parameter, edge replication,
/// and half-pixel sample positions. Normalize the resulting RGB channel planes to [0, 1].
fn resize_rgb(image: &VisionImage<'_>) -> Vec<f32> {
    let xs = samples(image.width);
    let ys = samples(image.height);
    let mut normalized = vec![0.0_f32; 3 * EDGE * EDGE];
    let width = image.width as usize;
    for (y, (rows, wy)) in ys.iter().enumerate() {
        for (x, (cols, wx)) in xs.iter().enumerate() {
            let mut rgb = [0.0_f32; 3];
            for (&source_y, wy) in rows.iter().zip(wy) {
                for (&source_x, wx) in cols.iter().zip(wx) {
                    let offset = 3 * (source_y * width + source_x);
                    let weight = wx * wy;
                    for (ch, target) in rgb.iter_mut().enumerate() {
                        *target += weight * f32::from(image.rgb[offset + ch]);
                    }
                }
            }
            for (ch, value) in rgb.into_iter().enumerate() {
                normalized[ch * EDGE * EDGE + y * EDGE + x] = value.round().clamp(0.0, 255.0) / 255.0;
            }
        }
    }
    normalized
}

fn samples(length: u32) -> [([usize; 4], [f32; 4]); EDGE] {
    let scale = length as f32 / EDGE as f32;
    std::array::from_fn(|index| {
        let source = (index as f32 + 0.5) * scale - 0.5;
        let left = source.floor() as i32 - 1;
        let positions = std::array::from_fn::<_, 4, _>(|i| left + i as i32);
        (positions.map(|i| i.clamp(0, length as i32 - 1) as usize), positions.map(|i| cubic((source - i as f32).abs())))
    })
}

fn cubic(distance: f32) -> f32 {
    const A: f32 = -0.75;
    if distance <= 1.0 {
        ((A + 2.0) * distance - (A + 3.0)) * distance * distance + 1.0
    } else if distance < 2.0 {
        ((A * distance - 5.0 * A) * distance + 8.0 * A) * distance - 4.0 * A
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_cyclic_valid_quads_and_disregards_invalid_model_rows() {
        let mut row = [22.0, 0.7, 0.0, 0.0, 10.0, 0.0, 10.0, 20.0, 0.0, 20.0];
        assert_eq!(detection(&row, 100, 100).map(|region| region.class), Some(LayoutClass::Text));
        row[0] = 22.5;
        assert!(detection(&row, 100, 100).is_none());
        row[0] = 22.0;
        row[2] = f32::NAN;
        assert!(detection(&row, 100, 100).is_none());
        row[2] = 0.0;
        row.swap(6, 8);
        assert!(detection(&row, 100, 100).is_none());
    }

    #[test]
    fn multipixel_resize_preserves_rgb_channel_planes_at_image_edges() {
        let image = VisionImage { width: 2, height: 1, rgb: &[17, 0, 50, 0, 41, 50] };
        let tensor = resize_rgb(&image);
        let plane = EDGE * EDGE;
        assert!(tensor[0] > tensor[EDGE - 1]);
        assert!(tensor[plane] < tensor[plane + EDGE - 1]);
        assert_eq!(tensor[2 * plane], 50.0 / 255.0);
        assert_eq!(tensor[3 * plane - 1], 50.0 / 255.0);
    }
}
