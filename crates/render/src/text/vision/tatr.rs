//! Pinned Table Transformer structure model (Smock et al., PubTables-1M, CVPR 2022; weights
//! microsoft/table-transformer-structure-recognition-v1.1-all, MIT). The ONNX graph is the published conversion of
//! those weights; its preprocessing is the checkpoint's own: RGB scaled to [0, 1] and normalized with the ImageNet
//! mean and deviation, with the longer side at 800 pixels, which the caller renders directly.

use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::sync::{Arc, Mutex};

use rten::{Model, NodeId, RunOptions, ThreadPool, Value};
use sha2::{Digest, Sha256};

use super::{TABLE_EDGE, TableClass, TableObject, TableProvider, VisionError, VisionImage};

const MODEL_SHA256: [u8; 32] = [
    0x72, 0xcc, 0x56, 0xf6, 0xdb, 0x91, 0x13, 0x2d, 0xf1, 0x6f, 0xb7, 0xf9, 0x9b, 0x2b, 0x70, 0x33, 0xa2, 0x87, 0x94, 0x8d, 0x6c, 0x56, 0x56, 0xec,
    0xbb, 0xec, 0x19, 0x5d, 0xb0, 0xca, 0xad, 0x03,
];
const MODEL_BYTES: u64 = 115_819_060;
const QUERIES: usize = 125;
/// Six object classes and "no object".
const LOGITS: usize = 7;
const MIN_CONFIDENCE: f32 = 0.5;
const MEAN: [f32; 3] = [0.485, 0.456, 0.406];
const DEVIATION: [f32; 3] = [0.229, 0.224, 0.225];
const CLASSES: [TableClass; 6] =
    [TableClass::Table, TableClass::Column, TableClass::Row, TableClass::ColumnHeader, TableClass::ProjectedRowHeader, TableClass::SpanningCell];

/// The supported structure model in a local RTen session, shared by background jobs one crop at a time.
pub struct TableTransformer {
    model: Model,
    input: NodeId,
    output: [NodeId; 2],
    thread_pool: Arc<ThreadPool>,
    active: Mutex<()>,
}

impl TableTransformer {
    /// Load only the pinned release, checking size and SHA-256 before RTen parses it. Belongs on a background worker.
    pub fn load(path: &Path) -> Result<Self, VisionError> {
        let file = File::open(path)?;
        let metadata = file.metadata()?;
        if !metadata.is_file() || metadata.len() != MODEL_BYTES {
            return Err(VisionError::Integrity);
        }
        let mut bytes = Vec::with_capacity(MODEL_BYTES as usize + 1);
        file.take(MODEL_BYTES + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 != MODEL_BYTES || Sha256::digest(&bytes).as_slice() != MODEL_SHA256 {
            return Err(VisionError::Integrity);
        }
        let model = Model::load(bytes).map_err(runtime_error)?;
        let input = model.node_id("pixel_values").map_err(runtime_error)?;
        let output = [model.node_id("logits").map_err(runtime_error)?, model.node_id("pred_boxes").map_err(runtime_error)?];
        let threads = std::thread::available_parallelism().map_or(1, |count| count.get().min(4));
        Ok(Self { model, input, output, thread_pool: Arc::new(ThreadPool::with_num_threads(threads)), active: Mutex::new(()) })
    }
}

impl TableProvider for TableTransformer {
    fn revision(&self) -> &'static str {
        "microsoft/table-transformer-structure-recognition-v1.1-all@7587a7ef+onnx-76c3afa1"
    }

    fn recognize(&self, image: VisionImage<'_>) -> Result<Vec<TableObject>, VisionError> {
        let (width, height) = (image.width as usize, image.height as usize);
        if width == 0 || height == 0 || image.width.max(image.height) > TABLE_EDGE || image.rgb.len() != 3 * width * height {
            return Err(VisionError::Raster);
        }
        let _active = self.active.try_lock().map_err(|_| VisionError::Busy)?;
        let mut timer = crate::raster::SelectionTimer::start();
        let plane = width * height;
        let mut pixels = vec![0.0_f32; 3 * plane];
        for (i, rgb) in image.rgb.as_chunks::<3>().0.iter().enumerate() {
            for (channel, &value) in rgb.iter().enumerate() {
                pixels[channel * plane + i] = (f32::from(value) / 255.0 - MEAN[channel]) / DEVIATION[channel];
            }
        }
        let tensor = Value::from_shape([1, 3, height, width], pixels).map_err(runtime_error)?;
        timer.phase("table-preprocess");
        let [logits, boxes] = self
            .model
            .run_n(vec![(self.input, tensor.into())], self.output, Some(RunOptions::default().with_thread_pool(Some(self.thread_pool.clone()))))
            .map_err(runtime_error)?;
        timer.phase("table-inference");
        let (logit_shape, logits) = logits.into_shape_vec::<f32, 3>().map_err(|_| VisionError::Output)?;
        let (box_shape, boxes) = boxes.into_shape_vec::<f32, 3>().map_err(|_| VisionError::Output)?;
        if logit_shape != [1, QUERIES, LOGITS] || box_shape != [1, QUERIES, 4] {
            return Err(VisionError::Output);
        }
        let (w, h) = (image.width as f32, image.height as f32);
        let mut objects = Vec::new();
        for (scores, &[cx, cy, bw, bh]) in logits.as_chunks::<LOGITS>().0.iter().zip(boxes.as_chunks::<4>().0) {
            if !scores.iter().chain(&[cx, cy, bw, bh]).all(|v| v.is_finite()) {
                return Err(VisionError::Output);
            }
            // The likeliest object class, by softmax over every class and "no object", at the threshold or above.
            let top = scores.iter().copied().fold(f32::NEG_INFINITY, f32::max);
            let total: f32 = scores.iter().map(|s| (s - top).exp()).sum();
            let Some((class, &score)) = scores[..CLASSES.len()].iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)) else { continue };
            let confidence = (score - top).exp() / total;
            if confidence < MIN_CONFIDENCE {
                continue;
            }
            let bounds = [(cx - bw / 2.0) * w, (cy - bh / 2.0) * h, (cx + bw / 2.0) * w, (cy + bh / 2.0) * h];
            objects.push(TableObject { class: CLASSES[class], confidence, bounds });
        }
        timer.phase("table-postprocess");
        Ok(objects)
    }
}

fn runtime_error(error: impl std::fmt::Display) -> VisionError {
    VisionError::Runtime(error.to_string())
}
