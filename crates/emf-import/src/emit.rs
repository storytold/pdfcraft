// Copyright (c) 2026 Ken Mantle (KenM76). MIT; adapted from pdfcer's emf_import/mod.rs.
//! The Form XObject for a whole picture, and what every item shares: clips and alpha.

use std::collections::HashMap;
use std::sync::Arc;

use craft_metafile::{Picture, PlacedClip, PlacedItem};
use kurbo::{BezPath, Rect};
use pdfcraft_cos::{Dict, ObjRef, Object};

use crate::notes::EmfImportNotes;
use crate::objects::{Canvas, ObjectTable, Res, name, real, reals, too_complex};
use crate::{EmfImportError, ImportedEmf, MAX_CONTENT_BYTES};

/// The largest side of a drawing, in points; past it the frame is not a drawing anyone placed.
const MAX_SIDE_PT: f64 = 1.0e6;

/// Everything one import builds while walking the placed items.
pub(crate) struct Emitter<'a> {
    pub(crate) pic: &'a Picture,
    pub(crate) table: ObjectTable,
    pub(crate) canvas: Canvas,
    pub(crate) notes: EmfImportNotes,
    alphas: HashMap<u8, ObjRef>,
    pub(crate) fonts: HashMap<usize, ObjRef>,
    pub(crate) patterns: HashMap<usize, ObjRef>,
    /// The image of each sampled tile (by `Arc` address), written once however many shapes it fills.
    pub(crate) sampled: HashMap<usize, ObjRef>,
    /// The region and clip paths of the `q` left open for the items that share them.
    open_clip: Option<OpenClip>,
}

struct OpenClip {
    region: Option<Arc<BezPath>>,
    clips: Vec<Arc<PlacedClip>>,
}

impl OpenClip {
    /// Whether an item with this region and these clips is limited by the same objects.
    fn matches(&self, region: Option<&Arc<BezPath>>, clips: &[Arc<PlacedClip>]) -> bool {
        let same_region = match (&self.region, region) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        same_region && self.clips.len() == clips.len() && self.clips.iter().zip(clips).all(|(a, b)| Arc::ptr_eq(a, b))
    }
}

pub(crate) fn emit_document(pic: &Picture) -> Result<ImportedEmf, EmfImportError> {
    let (w, h) = (f64::from(pic.width), f64::from(pic.height));
    if !pic.has_size() || w > MAX_SIDE_PT || h > MAX_SIDE_PT {
        return Err(EmfImportError::BadSize(w, h));
    }
    // The picture is in points, y down: placed at the identity, then flipped by the form's /Matrix.
    let placed = pic.place(Rect::new(0.0, 0.0, w, h), [0.0; 4]);
    let mut e = Emitter {
        pic,
        table: ObjectTable::default(),
        canvas: Canvas::default(),
        notes: EmfImportNotes::default(),
        alphas: HashMap::new(),
        fonts: HashMap::new(),
        patterns: HashMap::new(),
        sampled: HashMap::new(),
        open_clip: None,
    };
    e.notes.skipped_records = pic.skipped_records;
    e.notes.truncated = pic.truncated;
    e.notes.dropped_images = pic.dropped_images;
    e.notes.ignored_clips = pic.ignored_clips;
    e.notes.unplayed_raster_ops = pic.unplayed_raster_ops;
    e.notes.dropped_items = pic.items.len().saturating_sub(placed.len());
    for item in &placed {
        e.item(item)?;
        if e.canvas.out.len().saturating_add(e.table.used()) > MAX_CONTENT_BYTES {
            return Err(too_complex());
        }
    }
    e.close_clip();
    e.finish(w, h)
}

impl Emitter<'_> {
    fn item(&mut self, item: &PlacedItem) -> Result<(), EmfImportError> {
        match item {
            PlacedItem::Path { .. } => self.path_item(item),
            PlacedItem::Bitmap { .. } => self.bitmap_item(item),
            PlacedItem::Pattern { .. } => self.pattern_item(item),
            PlacedItem::Text { .. } => self.text_item(item),
        }
    }

    fn finish(mut self, w: f64, h: f64) -> Result<ImportedEmf, EmfImportError> {
        let mut d = Dict::new();
        d.set(b"Type".to_vec(), name(b"XObject"));
        d.set(b"Subtype".to_vec(), name(b"Form"));
        d.set(b"BBox".to_vec(), reals(&[0.0, 0.0, w, h]));
        // The picture's y axis points down; the form turns it up.
        d.set(b"Matrix".to_vec(), reals(&[1.0, 0.0, 0.0, -1.0, 0.0, h]));
        d.set(b"Resources".to_vec(), Object::Dict(self.canvas.resources()));
        let root = self.table.push_stream(d, &self.canvas.out)?;
        Ok(ImportedEmf { width: w, height: h, objects: self.table.objects, root, notes: self.notes })
    }

    /// Limit the next item to its region and clip paths, written once for consecutive items
    /// that share them, then open the item's own `q`.
    pub(crate) fn begin(&mut self, region: Option<&Arc<BezPath>>, clips: &[Arc<PlacedClip>]) {
        let same = match &self.open_clip {
            Some(open) => open.matches(region, clips),
            None => region.is_none() && clips.is_empty(),
        };
        if !same {
            self.close_clip();
            if region.is_some() || !clips.is_empty() {
                self.canvas.op("q");
                if let Some(r) = region {
                    self.clip_path(r, false);
                }
                for c in clips {
                    self.clip_path(&c.path, c.even_odd);
                }
                self.open_clip = Some(OpenClip { region: region.cloned(), clips: clips.to_vec() });
            }
        }
        self.canvas.op("q");
    }

    /// Close the `q` that holds the clips, if one is open.
    fn close_clip(&mut self) {
        if self.open_clip.take().is_some() {
            self.canvas.op("Q");
        }
    }

    pub(crate) fn end(&mut self) {
        self.canvas.op("Q");
    }

    pub(crate) fn clip_path(&mut self, path: &BezPath, even_odd: bool) {
        self.canvas.path(path);
        self.canvas.op(if even_odd { "W*" } else { "W" });
        self.canvas.op("n");
    }

    /// Select constant alpha `a` (0..=254) for the fill and the stroke that follow; opaque
    /// needs nothing.
    pub(crate) fn alpha(&mut self, a: u8) -> Result<(), EmfImportError> {
        if a == u8::MAX {
            return Ok(());
        }
        let id = match self.alphas.get(&a) {
            Some(id) => *id,
            None => {
                let mut d = Dict::new();
                d.set(b"Type".to_vec(), name(b"ExtGState"));
                d.set(b"CA".to_vec(), real(f64::from(a) / 255.0));
                d.set(b"ca".to_vec(), real(f64::from(a) / 255.0));
                let id = self.table.push(Object::Dict(d))?;
                self.alphas.insert(a, id);
                id
            }
        };
        let n = self.canvas.name(Res::ExtGState, id);
        self.canvas.name_op(&n, "gs");
        Ok(())
    }
}
