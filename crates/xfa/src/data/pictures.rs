//! Image values in datasets (XFA 3.3 pp. 146–148). The value exposed to scripts remains
//! the original XML text. Only the image field asks for decoded or package-local bytes.

use std::{borrow::Cow, collections::HashMap, sync::Arc};

use base64::Engine as _;

use super::{DataNode, XFA_DATA_NS};
use crate::xml::Node;

const MAX_IMAGE: usize = 32 << 20;
const MAX_ENCODED: usize = MAX_IMAGE.div_ceil(3) * 4;
const TOO_BIG: &str = "the picture in the data is larger than 32 MB and is left out";

#[derive(Clone, Debug, PartialEq)]
pub struct DataPicture {
    encoding: Encoding,
    reference: Option<Reference>,
}

#[derive(Clone, Debug, PartialEq)]
enum Encoding {
    Base64,
    Characters,
    Unsupported,
}

#[derive(Clone, Debug, PartialEq)]
struct Reference {
    href: String,
    bytes: Option<Arc<[u8]>>,
}

fn image_type(node: Node<'_>) -> bool {
    node.attribute((XFA_DATA_NS, "contentType")).and_then(|t| t.get(..6)).is_some_and(|prefix| prefix.eq_ignore_ascii_case("image/"))
}

pub(super) fn picture(node: Node<'_>) -> Option<Box<DataPicture>> {
    if !image_type(node) {
        return None;
    }
    let encoding = match node.attribute((XFA_DATA_NS, "transferEncoding")) {
        Some("cdata") => Encoding::Characters,
        None | Some("base64") => Encoding::Base64,
        Some(_) => Encoding::Unsupported,
    };
    let reference = node.attribute("href").map(|href| Reference { href: href.to_string(), bytes: None });
    if reference.is_none() && encoding == Encoding::Base64 {
        return None;
    }
    Some(Box::new(DataPicture { encoding, reference }))
}

fn decode(text: &str, characters: bool) -> Result<Vec<u8>, &'static str> {
    let bytes = if characters {
        text.chars()
            .take(MAX_IMAGE + 1)
            .map(|c| u8::try_from(u32::from(c)).map_err(|_| "the image data contains a character outside the byte range"))
            .collect::<Result<Vec<_>, _>>()?
    } else {
        let compact: Vec<_> = text.bytes().filter(|b| !b.is_ascii_whitespace()).take(MAX_ENCODED + 1).collect();
        if compact.len() > MAX_ENCODED {
            return Err(TOO_BIG);
        }
        base64::engine::general_purpose::STANDARD.decode(compact).map_err(|_| "the data holds no readable picture (not base64) and is left out")?
    };
    if bytes.len() > MAX_IMAGE { Err(TOO_BIG) } else { Ok(bytes) }
}

impl DataNode {
    pub(crate) fn picture_bytes(&self) -> Result<Option<Cow<'_, [u8]>>, &'static str> {
        if self.text.is_empty()
            && let Some(Reference { bytes, .. }) = self.picture.as_ref().and_then(|p| p.reference.as_ref())
        {
            return bytes.as_deref().map(Cow::Borrowed).map(Some).ok_or("the referenced picture was not found inside the form");
        }
        if self.text.is_empty() {
            return Ok(None);
        }
        let encoding = self.picture.as_ref().map(|p| &p.encoding);
        if matches!(encoding, Some(Encoding::Unsupported)) {
            return Err("the picture uses an unsupported transfer encoding");
        }
        let bytes = decode(&self.text, matches!(encoding, Some(Encoding::Characters)))?;
        Ok((!bytes.is_empty()).then_some(Cow::Owned(bytes)))
    }

    pub(crate) fn resolve_picture_links(&mut self, lookup: &mut impl FnMut(&str) -> Option<Arc<[u8]>>) {
        // Inline data takes precedence. Unused links must not spend the image budget.
        if self.text.is_empty()
            && let Some(Reference { href, bytes }) = self.picture.as_mut().and_then(|p| p.reference.as_mut())
            && bytes.is_none()
        {
            *bytes = lookup(href);
        }
        for child in &mut self.children {
            child.resolve_picture_links(lookup);
        }
    }
}

/// Look up fragment identifiers only in this XML package. Decode each referenced element once,
/// even if several fields display it. Unresolved references can still name a PDF XFAImages entry.
pub(super) fn resolve_fragments(root: &mut DataNode, data: Node<'_>) {
    let mut wanted: HashMap<_, Option<Arc<[u8]>>> = data
        .descendants()
        .filter(|n| n.is_element() && image_type(*n))
        .filter(|n| !n.children().any(|c| c.is_text() && c.text().is_some_and(|s| !s.is_empty())))
        .filter_map(|n| n.attribute("href")?.strip_prefix('#'))
        .filter(|id| !id.is_empty())
        .map(|id| (id, None))
        .collect();
    if wanted.is_empty() {
        return;
    }
    let mut remaining = 128 << 20;
    for n in data.document().descendants().filter(|n| n.is_element()) {
        let Some(id) = n.attribute("id").or_else(|| n.attribute(("http://www.w3.org/XML/1998/namespace", "id"))) else { continue };
        let Some(slot) = wanted.get_mut(id) else { continue };
        if slot.is_some() || remaining == 0 || n.children().any(|c| c.is_element()) {
            continue;
        }
        let encoding = n.attribute((XFA_DATA_NS, "transferEncoding")).or_else(|| n.attribute("transferEncoding"));
        if !matches!(encoding, None | Some("base64" | "cdata")) {
            continue;
        }
        let text: String = n.children().filter(|c| c.is_text()).filter_map(|c| c.text()).collect();
        if let Ok(bytes) = decode(&text, encoding == Some("cdata"))
            && bytes.len() <= remaining
            && crate::image::kind(&bytes).is_some()
        {
            remaining -= bytes.len();
            *slot = Some(bytes.into());
        }
    }
    root.resolve_picture_links(&mut |href| wanted.get(href.strip_prefix('#')?)?.clone());
}
