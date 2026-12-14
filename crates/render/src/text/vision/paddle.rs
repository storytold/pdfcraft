//! Local RTen sessions for pinned PaddleOCR exports. A session runs one job at a time.
use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::sync::{Arc, Mutex};

use rten::{Model, NodeId, RunOptions, ThreadPool, Value};
use sha2::{Digest, Sha256};

use super::{LayoutClass, LayoutProvider, MAX_REGIONS, VisionError, VisionImage, VisionRegion, raster_pixels};

const EDGE: usize = 640;
const MODEL_SHA256: [u8; 32] = [
    0x1c, 0xfe, 0xd2, 0x01, 0x15, 0x0a, 0x3e, 0x29, 0x2e, 0x69, 0x59, 0x6e, 0x49, 0xf0, 0xf4, 0xde, 0xb0, 0x51, 0x3a, 0x28, 0x9d, 0xb4, 0xf3, 0x8e,
    0x46, 0xc5, 0xa0, 0x1a, 0x39, 0x41, 0xe1, 0xb4,
];

pub(super) struct Session {
    model: Model,
    image: NodeId,
    output: [NodeId; 2],
    thread_pool: Arc<ThreadPool>,
    active: Mutex<()>,
}

impl Session {
    pub(super) fn load(path: &Path, size: usize, digest: [u8; 32], input: &str) -> Result<Self, VisionError> {
        let mut timer = crate::raster::SelectionTimer::start();
        if !path.metadata()?.is_file() {
            return Err(VisionError::Integrity);
        }
        let file = File::open(path)?;
        let metadata = file.metadata()?;
        if !metadata.is_file() || metadata.len() != size as u64 {
            return Err(VisionError::Integrity);
        }
        let mut bytes = Vec::with_capacity(size + 1);
        file.take(size as u64 + 1).read_to_end(&mut bytes)?;
        timer.phase("model-read");
        if bytes.len() != size || Sha256::digest(&bytes).as_slice() != digest {
            return Err(VisionError::Integrity);
        }
        timer.phase("model-sha256");
        let model = Model::load(bytes).map_err(runtime_error)?;
        let image = model.node_id(input).map_err(runtime_error)?;
        let output = [model.node_id("fetch_name_0").map_err(runtime_error)?, model.node_id("fetch_name_1").map_err(runtime_error)?];
        let threads = std::thread::available_parallelism().map_or(1, |count| count.get().min(4));
        timer.phase("rten-load");
        Ok(Self { model, image, output, thread_pool: Arc::new(ThreadPool::with_num_threads(threads)), active: Mutex::new(()) })
    }

    pub(super) fn run(&self, image: Value, scale: Option<[f32; 2]>) -> Result<[Value; 2], VisionError> {
        let _active = self.active.try_lock().map_err(|_| VisionError::Busy)?;
        let mut inputs = vec![(self.image, image.into())];
        if let Some(scale) = scale {
            let id = self.model.node_id("scale_factor").map_err(runtime_error)?;
            inputs.push((id, Value::from_shape([1, 2], scale.to_vec()).map_err(runtime_error)?.into()));
        }
        self.model.run_n(inputs, self.output, Some(RunOptions::default().with_thread_pool(Some(self.thread_pool.clone())))).map_err(runtime_error)
    }
}

fn runtime_error(error: impl std::fmt::Display) -> VisionError {
    VisionError::Runtime(error.to_string())
}

pub(super) fn normalize(channel: usize, sample: f32) -> f32 {
    (sample / 255.0 - [0.485, 0.456, 0.406][channel]) / [0.229, 0.224, 0.225][channel]
}

/// PP-DocLayout-M detects regions. The native layout determines their reading order.
pub struct PpDocLayoutM(Session);

impl PpDocLayoutM {
    pub fn load(path: &Path) -> Result<Self, VisionError> {
        Session::load(path, 23_499_732, MODEL_SHA256, "image").map(Self)
    }
}

impl LayoutProvider for PpDocLayoutM {
    fn revision(&self) -> &'static str {
        "pp-doclayout-m-1cfed201-1"
    }
    fn detect(&self, image: VisionImage<'_>) -> Result<Vec<VisionRegion>, VisionError> {
        if image.rgb.len() != 3 * raster_pixels(image.width, image.height)? {
            return Err(VisionError::Raster);
        }
        let mut timer = crate::raster::SelectionTimer::start();
        let pixels = Value::from_shape([1, 3, EDGE, EDGE], resize_rgb(&image)).map_err(runtime_error)?;
        timer.phase("image-preprocess");
        let scale = [EDGE as f32 / image.height as f32, EDGE as f32 / image.width as f32];
        let [boxes, _] = self.0.run(pixels, Some(scale))?;
        timer.phase("rten-inference");
        let ([count, fields], data) = boxes.into_shape_vec::<f32, 2>().map_err(|_| VisionError::Output)?;
        if fields != 6 || count > MAX_REGIONS {
            return Err(VisionError::Output);
        }
        let regions = data.as_chunks::<6>().0.iter().filter_map(|row| detection(row, image.width, image.height)).collect();
        timer.phase("detector-postprocess");
        Ok(regions)
    }
}

fn detection(row: &[f32; 6], width: u32, height: u32) -> Option<VisionRegion> {
    use LayoutClass::{
        Abstract, Algorithm, AsideText, Chart, Content, DisplayFormula, DocumentTitle, FigureTitle, Footer, FooterImage, Footnote, FormulaNumber,
        Header, HeaderImage, Image, Number, ParagraphTitle, Reference, Seal, Table, Text,
    };
    // inference.yml label_list. Table, chart and figure titles have the same caption role.
    const LABELS: [LayoutClass; 23] = [
        ParagraphTitle,
        Image,
        Text,
        Number,
        Abstract,
        Content,
        FigureTitle,
        DisplayFormula,
        Table,
        FigureTitle,
        Reference,
        DocumentTitle,
        Footnote,
        Header,
        Algorithm,
        Footer,
        Seal,
        FigureTitle,
        Chart,
        FormulaNumber,
        HeaderImage,
        FooterImage,
        AsideText,
    ];
    let [label, confidence, x0, y0, x1, y1] = *row;
    if !row.iter().all(|n| n.is_finite()) || label < 0. || label.fract() != 0. || !(0.5..=1.).contains(&confidence) {
        return None;
    }
    let class = *LABELS.get(label as usize)?;
    let (x0, y0, x1, y1) = (x0.max(0.), y0.max(0.), x1.min(width as f32), y1.min(height as f32));
    (x0 < x1 && y0 < y1).then_some(VisionRegion { class, confidence, quad: [[x0, y0], [x1, y0], [x1, y1], [x0, y1]] })
}

/// The export uses an 640×640 bicubic resize, regardless of the raster's aspect ratio.
/// Apply separable cubic interpolation with the OpenCV cubic parameter, edge replication,
/// and half-pixel sample positions. Normalize the resulting RGB channel planes with the ImageNet mean and deviation.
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
                normalized[ch * EDGE * EDGE + y * EDGE + x] = normalize(ch, value.round().clamp(0.0, 255.0));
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
    fn labels_use_the_medium_model_map_and_reject_invalid_boxes() {
        let mut row = [8., 0.9, 1., 2., 11., 22.];
        assert_eq!(detection(&row, 100, 100).unwrap().class, LayoutClass::Table);
        for label in [-1., 1.5, 23., f32::NAN] {
            row[0] = label;
            assert!(detection(&row, 100, 100).is_none());
        }
        row[0] = 2.;
        row[2] = 12.;
        assert!(detection(&row, 100, 100).is_none());
    }

    #[test]
    fn multipixel_resize_preserves_rgb_channel_planes_at_image_edges() {
        let image = VisionImage { width: 2, height: 1, rgb: &[17, 0, 50, 0, 41, 50] };
        let tensor = resize_rgb(&image);
        let plane = EDGE * EDGE;
        assert!(tensor[0] > tensor[EDGE - 1]);
        assert!(tensor[plane] < tensor[plane + EDGE - 1]);
        assert_eq!(tensor[2 * plane], normalize(2, 50.));
        assert_eq!(tensor[3 * plane - 1], normalize(2, 50.));
    }
}
