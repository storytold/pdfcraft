// Copyright (c) 2026 Ken Mantle (KenM76). MIT; adapted from pdfcer's emf_import/raster.rs.
//! Bitmaps and pattern brushes.

use std::sync::Arc;

use craft_metafile::{Item, PlacedClip, PlacedItem, Tile};
use kurbo::BezPath;
use pdfcraft_cos::{Dict, ObjRef, Object};

use crate::emit::Emitter;
use crate::objects::{Res, name, real, reals};
use crate::{EmfImportError, MAX_BITMAP_PIXELS};

impl Emitter<'_> {
    /// A bitmap stretched into its place, inside its clips.
    pub(crate) fn bitmap_item(&mut self, item: &PlacedItem) -> Result<(), EmfImportError> {
        let PlacedItem::Bitmap { index, transform, region, clips, .. } = item else { return Ok(()) };
        let Some(Item::Bitmap { width, height, rgba, .. }) = self.pic.items.get(*index) else { return Ok(()) };
        let Some(image) = self.image_xobject(*width, *height, rgba, false)? else {
            self.notes.dropped_items = self.notes.dropped_items.saturating_add(1);
            return Ok(());
        };
        // The unit square of the transform runs y down; an image's unit square runs y up.
        let [a, b, c, d, e, f] = transform.as_coeffs();
        let n = self.canvas.name(Res::XObject, image);
        self.begin(region.as_ref(), clips);
        self.canvas.cm([a, b, -c, -d, c + e, d + f]);
        self.canvas.name_op(&n, "Do");
        self.end();
        Ok(())
    }

    /// A path filled with a tile: repeated, or placed once when the tile is sampled.
    pub(crate) fn pattern_item(&mut self, item: &PlacedItem) -> Result<(), EmfImportError> {
        let PlacedItem::Pattern { index, path, even_odd, tile, region, clips } = item else { return Ok(()) };
        let Some(Item::Pattern { tile: t, .. }) = self.pic.items.get(*index) else { return Ok(()) };
        if t.sampled {
            return self.sampled_item(t, path, *even_odd, tile.as_coeffs(), region.as_ref(), clips);
        }
        let key = Arc::as_ptr(t) as usize;
        let id = match self.patterns.get(&key) {
            Some(id) => Some(*id),
            None => {
                let id = self.tiling_pattern(t, tile.as_coeffs())?;
                if let Some(id) = id {
                    self.patterns.insert(key, id);
                }
                id
            }
        };
        let Some(id) = id else {
            self.notes.dropped_items = self.notes.dropped_items.saturating_add(1);
            return Ok(());
        };
        let n = self.canvas.name(Res::Pattern, id);
        self.begin(region.as_ref(), clips);
        self.canvas.name_op(b"Pattern", "cs");
        self.canvas.name_op(&n, "scn");
        self.canvas.path(path);
        self.canvas.op(if *even_odd { "f*" } else { "f" });
        self.end();
        Ok(())
    }

    /// A sampled tile (a gradient or texture): its image, written once per tile however many
    /// shapes it fills, drawn smoothed inside each path. `m` maps tile pixels to the form's space.
    fn sampled_item(
        &mut self,
        t: &Arc<Tile>,
        path: &BezPath,
        even_odd: bool,
        m: [f64; 6],
        region: Option<&Arc<BezPath>>,
        clips: &[Arc<PlacedClip>],
    ) -> Result<(), EmfImportError> {
        let key = Arc::as_ptr(t) as usize;
        let image = match self.sampled.get(&key) {
            Some(id) => Some(*id),
            None => {
                let id = self.image_xobject(t.width, t.height, &t.rgba, true)?;
                if let Some(id) = id {
                    self.sampled.insert(key, id);
                }
                id
            }
        };
        let Some(image) = image else {
            self.notes.dropped_items = self.notes.dropped_items.saturating_add(1);
            return Ok(());
        };
        let (w, h) = (f64::from(t.width), f64::from(t.height));
        let n = self.canvas.name(Res::XObject, image);
        self.begin(region, clips);
        self.clip_path(path, even_odd);
        // The unit square of an image runs y up; the tile's pixels run y down.
        self.canvas.cm([w * m[0], w * m[1], -h * m[2], -h * m[3], h * m[2] + m[4], h * m[3] + m[5]]);
        self.canvas.name_op(&n, "Do");
        self.end();
        Ok(())
    }

    /// A tiling pattern (ISO 32000-1 §8.7.3) whose cell is the tile's bitmap; `m` maps tile
    /// pixels to the form's space. `None` when the tile has no usable pixels.
    fn tiling_pattern(&mut self, tile: &Tile, m: [f64; 6]) -> Result<Option<ObjRef>, EmfImportError> {
        let Some(image) = self.image_xobject(tile.width, tile.height, &tile.rgba, false)? else { return Ok(None) };
        let (w, h) = (f64::from(tile.width), f64::from(tile.height));
        let mut xo = Dict::new();
        xo.set(b"Im".to_vec(), Object::Ref(image));
        let mut res = Dict::new();
        res.set(b"XObject".to_vec(), Object::Dict(xo));
        let mut d = Dict::new();
        d.set(b"Type".to_vec(), name(b"Pattern"));
        d.set(b"PatternType".to_vec(), Object::Int(1));
        d.set(b"PaintType".to_vec(), Object::Int(1));
        d.set(b"TilingType".to_vec(), Object::Int(1));
        d.set(b"BBox".to_vec(), reals(&[0.0, 0.0, w, h]));
        d.set(b"XStep".to_vec(), real(w));
        d.set(b"YStep".to_vec(), real(h));
        d.set(b"Matrix".to_vec(), reals(&m));
        d.set(b"Resources".to_vec(), Object::Dict(res));
        // Tile pixels run y down; the image's unit square runs y up.
        let content = format!("{w} 0 0 -{h} 0 {h} cm\n/Im Do\n");
        Ok(Some(self.table.push_stream(d, content.as_bytes())?))
    }

    /// An RGB image XObject, with a soft mask when any pixel is not opaque. `None` for a size
    /// that is zero, over [`MAX_BITMAP_PIXELS`], or does not match the pixel data.
    fn image_xobject(&mut self, width: u32, height: u32, rgba: &[u8], smooth: bool) -> Result<Option<ObjRef>, EmfImportError> {
        let pixels = u64::from(width).saturating_mul(u64::from(height));
        let want = usize::try_from(pixels).ok().and_then(|p| p.checked_mul(4));
        if pixels == 0 || pixels > MAX_BITMAP_PIXELS || want != Some(rgba.len()) {
            return Ok(None);
        }
        let mut rgb = Vec::with_capacity(rgba.len() / 4 * 3);
        let mut alpha = Vec::with_capacity(rgba.len() / 4);
        for px in rgba.as_chunks::<4>().0 {
            rgb.extend_from_slice(&px[..3]);
            alpha.push(px[3]);
        }
        let mut d = image_dict(width, height, b"DeviceRGB");
        if smooth {
            d.set(b"Interpolate".to_vec(), Object::Bool(true));
        }
        if alpha.iter().any(|a| *a != u8::MAX) {
            let mask = self.table.push_stream(image_dict(width, height, b"DeviceGray"), &alpha)?;
            d.set(b"SMask".to_vec(), Object::Ref(mask));
        }
        Ok(Some(self.table.push_stream(d, &rgb)?))
    }
}

fn image_dict(width: u32, height: u32, space: &[u8]) -> Dict {
    let mut d = Dict::new();
    d.set(b"Type".to_vec(), name(b"XObject"));
    d.set(b"Subtype".to_vec(), name(b"Image"));
    d.set(b"Width".to_vec(), Object::Int(i64::from(width)));
    d.set(b"Height".to_vec(), Object::Int(i64::from(height)));
    d.set(b"ColorSpace".to_vec(), name(space));
    d.set(b"BitsPerComponent".to_vec(), Object::Int(8));
    d
}
