//! The 3D models on a page (ISO 32000-2 §13.6), read so a renderer can draw them.

pub use pdfcraft_annot::{MAX_MODEL_BYTES, Model3d, Model3dKind};

use crate::Document;

impl Document {
    /// The `/Annots` positions of the 3D annotations on 0-based `page`, in order.
    pub fn model_3d_annotations(&self, page: usize) -> Result<Vec<usize>, String> {
        let editor = self.editor.as_ref().ok_or("the document can't be read")?;
        pdfcraft_annot::model_3d_annotations(&editor.cos, page).map_err(|e| e.to_string())
    }

    /// The decoded model of the 3D annotation at `/Annots` position `index` on 0-based `page`.
    pub fn model_3d(&self, page: usize, index: usize) -> Result<Model3d, String> {
        let editor = self.editor.as_ref().ok_or("the document can't be read")?;
        pdfcraft_annot::model_3d(&editor.cos, page, index).map_err(|e| e.to_string())
    }
}

/// Snapshot annotation placement only. Scripts need neither the model bytes
/// nor a decoded poster. Borrow direct arrays and dictionaries in place.
pub(crate) fn script_models(doc: &pdfcraft_cos::Document) -> Option<std::sync::Arc<[pdfcraft_js::Annot3d]>> {
    use pdfcraft_cos::Object;
    fn resolve<'a>(doc: &pdfcraft_cos::Document, value: &'a Object, held: &'a mut Option<std::sync::Arc<Object>>) -> &'a Object {
        if value.as_ref().is_some() { held.insert(doc.resolve(value)) } else { value }
    }
    let rect = |value: &Object| {
        let mut held = None;
        let value = resolve(doc, value, &mut held);
        let [a, b, c, d] = value.as_array()?.as_slice() else { return None };
        let number = |n: &Object| n.as_f64().or_else(|| n.as_ref().and_then(|_| doc.resolve(n).as_f64())).filter(|v| v.is_finite());
        let (x, y, u, v) = (number(a)?, number(b)?, number(c)?, number(d)?);
        Some([x.min(u), y.min(v), x.max(u), y.max(v)])
    };
    let mut result = Vec::new();
    let mut entries = 32_768usize;
    let mut bytes = 1usize << 20;
    for (page, p) in pdfcraft_model::pages(doc).iter().enumerate() {
        let Some(list) = p.dict.get(b"Annots") else { continue };
        let mut held = None;
        let list = resolve(doc, list, &mut held);
        let Some(items) = list.as_array() else { continue };
        entries = entries.checked_sub(items.len())?;
        for item in items {
            let mut held = None;
            let item = resolve(doc, item, &mut held);
            let Some(d) = item.as_dict().filter(|d| d.name(b"Subtype") == Some(b"3D")) else { continue };
            if result.len() >= 1024 {
                return None;
            }
            let Some(bounds) = d.get(b"Rect").and_then(rect) else { continue };
            let [x, y, u, v] = bounds;
            let inner = d.get(b"3DB").and_then(rect).unwrap_or([0., 0., u - x, v - y]);
            if !inner.iter().all(|n| n.is_finite()) {
                continue;
            }
            let mut held = None;
            let name = d.get(b"NM").and_then(|o| resolve(doc, o, &mut held).as_string());
            bytes = bytes.checked_sub(name.map_or(0, |s| s.bytes.len()))?;
            let name = name.map(|s| s.to_text());
            result.push(pdfcraft_js::Annot3d { page, name, rect: bounds, inner });
        }
    }
    Some(result.into())
}
