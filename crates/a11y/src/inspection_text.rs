//! Bound the text materialized by one tag or figure listing.

use pdfcraft_cos::{Document, Object};

/// Budget for one listing, including repeat references to the same PDF string.
pub(crate) const MAX_INSPECTION_TEXT_BYTES: usize = 16 << 20;

pub(crate) struct TextBudget {
    left: usize,
    pub(crate) omitted: bool,
}

impl TextBudget {
    pub(crate) fn new(left: usize) -> Self {
        Self { left, omitted: false }
    }

    pub(crate) fn string(&mut self, object: &Object) -> Option<String> {
        let s = object.as_string()?;
        self.read(s.bytes.len(), || s.text_chars())
    }

    pub(crate) fn name(&mut self, bytes: &[u8]) -> Option<String> {
        self.read(bytes.len(), || {
            bytes.utf8_chunks().flat_map(|chunk| chunk.valid().chars().chain((!chunk.invalid().is_empty()).then_some(char::REPLACEMENT_CHARACTER)))
        })
    }

    /// Charge at least the source bytes to bound decoding work even if decoding fails to fit.
    fn read<I: Iterator<Item = char>>(&mut self, raw_len: usize, chars: impl FnOnce() -> I) -> Option<String> {
        if raw_len <= self.left {
            let mut decoded = String::new();
            for c in chars() {
                if c.len_utf8() > self.left - decoded.len() {
                    self.left -= raw_len;
                    self.omitted = true;
                    return None;
                }
                decoded.push(c);
            }
            self.left -= raw_len.max(decoded.len());
            return Some(decoded);
        }
        self.omitted = true;
        None
    }
}

/// Borrow direct values: Document::resolve clones non-reference objects, including strings.
pub(crate) fn with_resolved<T>(doc: &Document, object: &Object, read: impl FnOnce(&Object) -> T) -> T {
    if object.as_ref().is_some() { read(&doc.resolve(object)) } else { read(object) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pdfcraft_cos::PdfString;

    #[test]
    fn charges_utf8_expansion_and_never_returns_partial_values() {
        let value = Object::String(PdfString::literal(vec![0x80])); // PDFDocEncoding bullet, three UTF-8 bytes.
        let mut budget = TextBudget::new(5);
        assert_eq!(budget.string(&value).as_deref(), Some("•"));
        assert_eq!(budget.string(&value), None);
        assert!(budget.omitted);
        assert_eq!(budget.name(b"P").as_deref(), Some("P"));
    }
}
