//! A page's content streams rewritten one at a time: each stream keeps its own dictionary
//! (and so its marks, such as `/PCMark`), and only the streams that changed are replaced.

use pdfcraft_cos::{Dict, Document, ObjRef, Object, Stream};

use crate::EditError;

/// The decoded content streams of one page, in drawing order.
pub(crate) struct PageStreams {
    /// Each stream's object and dictionary.
    entries: Vec<(ObjRef, Dict)>,
    /// Each stream's decoded data, in the same order.
    pub(crate) data: Vec<Vec<u8>>,
}

impl PageStreams {
    /// The objects and dictionaries of `page_dict`'s `/Contents`, in drawing order, without
    /// decoding any stream's data. `None` when an entry is not a stream reference: a caller
    /// that cannot name every stream must not wrap the page. The placing transform reads these
    /// first to plan its copies, and decodes just the streams it copies through [`Self::decode_stream`];
    /// its separate operator scan (which has to see every stream's `q`/`Q`) reads the page content
    /// through `text::content_streams` instead.
    pub(crate) fn dictionaries(doc: &Document, page_dict: &Dict) -> Option<Vec<(ObjRef, Dict)>> {
        let refs: Vec<Object> = match page_dict.get(b"Contents") {
            None => Vec::new(),
            Some(c) => match &*doc.resolve(c) {
                Object::Array(a) => a.clone(),
                // A missing or null /Contents is a blank page. A literal null and an indirect
                // reference to null must take the same path, not fail the single-stream check.
                Object::Null => Vec::new(),
                _ => vec![c.clone()],
            },
        };
        let mut entries = Vec::with_capacity(refs.len());
        for e in &refs {
            let r = e.as_ref()?;
            let dict = match &*doc.get(r) {
                Object::Stream(s) => s.dict.clone(),
                _ => return None,
            };
            entries.push((r, dict));
        }
        Some(entries)
    }

    /// Decode one content stream that the placing transform copies: reading with
    /// [`Self::dictionaries`] first keeps this path for the marked `/PCAdded` streams alone, so
    /// plain streams are never decoded again here.
    pub(crate) fn decode_stream(doc: &Document, stream: ObjRef) -> Option<Vec<u8>> {
        let obj = doc.get(stream);
        let Object::Stream(s) = &*obj else { return None };
        let bytes = s.decoded().ok()?;
        #[cfg(test)]
        STREAMS_DECODED.with(|n| n.set(n.get() + 1));
        Some(bytes)
    }

    /// The streams of `page_dict`'s `/Contents`. `None` when one of them is not a stream or
    /// cannot be decoded: rewriting the others would draw the page differently, so the page is
    /// left alone. A page without content has no streams.
    pub(crate) fn read(doc: &Document, page_dict: &Dict) -> Option<Self> {
        let refs: Vec<Object> = match page_dict.get(b"Contents") {
            None => Vec::new(),
            Some(c) => match &*doc.resolve(c) {
                Object::Array(a) => a.clone(),
                Object::Null => Vec::new(),
                _ => vec![c.clone()],
            },
        };
        let mut entries = Vec::with_capacity(refs.len());
        let mut data = Vec::with_capacity(refs.len());
        for e in &refs {
            let r = e.as_ref()?;
            let (dict, bytes) = match &*doc.get(r) {
                Object::Stream(s) => (s.dict.clone(), s.decoded().ok()?),
                _ => return None,
            };
            data.push(bytes);
            entries.push((r, dict));
        }
        Some(Self { entries, data })
    }

    /// Put `new` in place of the streams that changed (`None` keeps a stream as it is). Each
    /// replacement is a new object with the old dictionary (minus its encoding), so a stream
    /// another page shares is not touched. Returns whether anything changed.
    pub(crate) fn write(self, doc: &mut Document, page: ObjRef, new: Vec<Option<Vec<u8>>>) -> Result<bool, EditError> {
        if new.iter().all(Option::is_none) {
            return Ok(false);
        }
        let mut refs: Vec<Object> = Vec::with_capacity(self.entries.len());
        for (i, (r, dict)) in self.entries.into_iter().enumerate() {
            match new.get(i).and_then(Option::as_ref) {
                Some(bytes) => {
                    let mut dict = dict;
                    for k in [&b"Length"[..], b"Filter", b"DecodeParms", b"DL"] {
                        dict.remove(k);
                    }
                    refs.push(Object::Ref(doc.add(Object::Stream(Stream::flate(dict, bytes)))));
                }
                None => refs.push(Object::Ref(r)),
            }
        }
        let contents = match <[Object; 1]>::try_from(refs) {
            Ok([one]) => one,
            Err(many) => Object::Array(many),
        };
        doc.update_dict(page, |d| d.set(b"Contents".to_vec(), contents))?;
        Ok(true)
    }
}

#[cfg(test)]
thread_local! {
    /// Content streams decoded through [`PageStreams::decode_stream`], so tests of the placing
    /// path can check that plain streams do not take this copying path.
    pub(crate) static STREAMS_DECODED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
