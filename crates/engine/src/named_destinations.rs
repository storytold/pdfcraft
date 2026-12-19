//! Named destinations from the document's repaired editing graph.

use pdfcraft_cos::{Object, PdfString};
use pdfcraft_render::DestView;

impl super::Document {
    /// Resolve one named destination against the editor's repaired object graph.
    pub fn named_destination(&self, name: &str) -> Option<(usize, DestView)> {
        let cos = &self.editor.as_ref()?.cos;
        let read = pdfcraft_organize::named_destinations(cos);
        let raw = named_entry(&read.entries, name)?;
        let explicit = pdfcraft_organize::resolve_destination(cos, raw)?;
        let pages = pdfcraft_model::pages(cos);
        let page = match explicit.first()? {
            Object::Ref(page) => pages.iter().position(|p| p.obj == *page)?,
            Object::Int(page) => usize::try_from(*page).ok().filter(|page| *page < pages.len())?,
            _ => return None,
        };
        let kind = explicit.get(1).and_then(|kind| cos.resolve(kind).as_name().map(<[u8]>::to_vec));
        let operands: Vec<Option<f32>> = explicit.iter().skip(2).take(4).map(|operand| cos.resolve(operand).as_f64().map(|n| n as f32)).collect();
        Some((page, DestView::from_operands(kind.as_deref(), &operands)))
    }
}

fn named_entry<'a>(entries: &'a [(Vec<u8>, Object)], name: &str) -> Option<&'a Object> {
    let pdfdoc: Option<Vec<u8>> = name.chars().map(pdfcraft_cos::pdfdoc_byte).collect();
    entries
        .iter()
        .find(|(key, _)| key.as_slice() == name.as_bytes())
        .or_else(|| pdfdoc.as_deref().and_then(|pdfdoc| entries.iter().find(|(key, _)| key.as_slice() == pdfdoc)))
        .or_else(|| entries.iter().find(|(key, _)| PdfString::literal(key.clone()).to_text() == name))
        .map(|(_, value)| value)
}

#[cfg(test)]
mod tests {
    use super::named_entry;
    use pdfcraft_cos::Object;

    #[test]
    fn named_destination_lookup_uses_page_reader_encoding_precedence() {
        let name = "Ã©";
        let utf8 = Object::Int(1);
        let pdfdoc = Object::Int(2);
        let text = Object::Int(3);
        let entries =
            vec![(b"\xc3\xa9".to_vec(), pdfdoc.clone()), (name.as_bytes().to_vec(), utf8.clone()), (vec![0xfe, 0xff, 0x00, b'X'], text.clone())];

        assert_eq!(named_entry(&entries, name), Some(&utf8), "raw UTF-8 bytes win");
        assert_eq!(named_entry(&entries[..1], name), Some(&pdfdoc), "PDFDocEncoding bytes are next");
        assert_eq!(named_entry(&entries[2..], "X"), Some(&text), "text-string decoding is last");
    }
}
