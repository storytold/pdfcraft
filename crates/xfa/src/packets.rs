//! The XDP packets inside a PDF (`/AcroForm /XFA`, ISO 32000-1 §12.7.8): either one stream
//! holding the whole XDP, or an array of (name, stream) pairs.

use pdfcraft_cos::{Document, Object};

use crate::XfaError;

/// Most decoded packet bytes read in total.
pub(crate) const MAX_XDP: usize = 64 << 20;
/// Most bytes all filter stages of all packets may decode together.
const MAX_DECODE_WORK: usize = 4 * MAX_XDP;

/// Most bytes of a template [`crate::parse`] takes, and of the text [`read_packets`] and
/// [`decode`] return. A UTF-16 packet within [`MAX_XDP`] grows by at most half going over to UTF-8
/// (a two-byte unit becomes at most three bytes; a four-byte pair stays four). Other text can grow
/// more: each byte of a packet that isn't valid UTF-8 may become a three-byte replacement
/// character, each bare `&` becomes the five bytes of `&amp;` (see [`repair_ampersands`]), and the
/// packets of an array are joined by newlines. So a packet within `MAX_XDP` need not fit: the
/// repair stops once its text would pass this limit, and `read_packets` holds what it assembles to
/// it too, so a template the reader returns always parses.
pub(crate) const MAX_TEMPLATE_TEXT: usize = MAX_XDP / 2 * 3;

/// `Err` once the XDP text assembled so far, `len` bytes, is past [`MAX_TEMPLATE_TEXT`].
fn check_text(len: usize) -> Result<(), XfaError> {
    if len > MAX_TEMPLATE_TEXT {
        return Err(XfaError::TooLarge(format!(
            "the XFA packets come to {len} bytes of text, past the {MAX_TEMPLATE_TEXT} bytes the reader accepts"
        )));
    }
    Ok(())
}

/// Most XML nodes read when the XDP is parsed for its configuration, as many as the template
/// parser allows.
const MAX_XDP_NODES: u32 = 2_000_000;

/// What was found in the XFA entry.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Packets {
    /// The XDP as one XML document (packets concatenated in order), or the template packet
    /// alone when there is no XDP envelope. Empty when the entry holds no template.
    pub xdp: String,
    /// `/NeedsRendering true`: the form expects to be laid out from the template.
    pub needs_rendering: bool,
    /// Whether the AcroForm has any fields of its own.
    pub has_fields: bool,
}

/// How a packet's bytes encode its text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Encoding {
    /// UTF-8, with or without a byte order mark.
    Utf8 { bom: bool },
    /// UTF-16, little-endian, with or without a byte order mark.
    Utf16Le { bom: bool },
    /// UTF-16, big-endian, with or without a byte order mark.
    Utf16Be { bom: bool },
}

fn utf16(bytes: &[u8], from: fn([u8; 2]) -> u16) -> Option<String> {
    let (chunks, rest) = bytes.as_chunks::<2>();
    if !rest.is_empty() {
        return None;
    }
    char::decode_utf16(chunks.iter().map(|c| from(*c))).collect::<Result<String, _>>().ok()
}

/// A packet's text and how it was encoded, when it decodes without loss: UTF-8 or UTF-16,
/// told apart by a byte order mark or (without one) by how `<` is written. `None` for
/// anything else (invalid UTF-8, a legacy encoding, a broken surrogate), which can be read
/// only approximately and so must not be written back. A bare `&` is escaped on the way in, so
/// the text is XML and what is written back is too; `Err` when that takes it past
/// [`MAX_TEMPLATE_TEXT`].
pub fn decode(bytes: &[u8]) -> Result<Option<(String, Encoding)>, XfaError> {
    match decode_exactly(bytes) {
        Some((text, encoding)) => Ok(Some((repair_ampersands(text, MAX_TEMPLATE_TEXT)?, encoding))),
        None => Ok(None),
    }
}

fn decode_exactly(bytes: &[u8]) -> Option<(String, Encoding)> {
    match bytes {
        [0xFF, 0xFE, rest @ ..] => utf16(rest, u16::from_le_bytes).map(|t| (t, Encoding::Utf16Le { bom: true })),
        [0xFE, 0xFF, rest @ ..] => utf16(rest, u16::from_be_bytes).map(|t| (t, Encoding::Utf16Be { bom: true })),
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8(rest.to_vec()).ok().map(|t| (t, Encoding::Utf8 { bom: true })),
        [b'<', 0, ..] => utf16(bytes, u16::from_le_bytes).map(|t| (t, Encoding::Utf16Le { bom: false })),
        [0, b'<', ..] => utf16(bytes, u16::from_be_bytes).map(|t| (t, Encoding::Utf16Be { bom: false })),
        _ => String::from_utf8(bytes.to_vec()).ok().map(|t| (t, Encoding::Utf8 { bom: false })),
    }
}

/// `text` in `encoding` (the inverse of [`decode`]).
pub fn encode(text: &str, encoding: Encoding) -> Vec<u8> {
    let units = |bom: bool, to: fn(u16) -> [u8; 2]| {
        let mut out = Vec::with_capacity(text.len().saturating_mul(2).saturating_add(2));
        if bom {
            out.extend_from_slice(&to(0xFEFF));
        }
        for u in text.encode_utf16() {
            out.extend_from_slice(&to(u));
        }
        out
    };
    match encoding {
        Encoding::Utf8 { bom } => {
            let mut out = Vec::with_capacity(text.len() + 3);
            if bom {
                out.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
            }
            out.extend_from_slice(text.as_bytes());
            out
        }
        Encoding::Utf16Le { bom } => units(bom, u16::to_le_bytes),
        Encoding::Utf16Be { bom } => units(bom, u16::to_be_bytes),
    }
}

/// A packet's text for reading: exact when it decodes, else UTF-8 with replacement characters.
/// Bare ampersands are left for the caller to repair.
fn to_text(bytes: &[u8]) -> String {
    if let Some((text, _)) = decode_exactly(bytes) {
        return text;
    }
    let lossy16 = |rest: &[u8], from: fn([u8; 2]) -> u16| -> String {
        char::decode_utf16(rest.as_chunks::<2>().0.iter().map(|c| from(*c))).map(|c| c.unwrap_or('\u{FFFD}')).collect()
    };
    match bytes {
        [0xFF, 0xFE, rest @ ..] => lossy16(rest, u16::from_le_bytes),
        [0xFE, 0xFF, rest @ ..] => lossy16(rest, u16::from_be_bytes),
        [b'<', 0, ..] => lossy16(bytes, u16::from_le_bytes),
        [0, b'<', ..] => lossy16(bytes, u16::from_be_bytes),
        _ => String::from_utf8_lossy(bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes)).into_owned(),
    }
}

/// Whether the XDP's configuration packet asks for dynamic rendering: `required` at
/// `config/acrobat/acrobat7/dynamicRender` (Designer writes it for a dynamic form). The packet is
/// the `config` child of the `xdp` root (a whole-XDP stream, or an array's packets read in order
/// between its preamble and postamble), or the document itself when it is a bare `config` packet.
/// An element of that name anywhere else (a data node, inside the template) is not it. XML that
/// doesn't parse, or has a DTD, asks for nothing.
pub(crate) fn requires_dynamic_render(xdp: &str) -> bool {
    let opts = crate::xml::ParsingOptions { allow_dtd: false, nodes_limit: MAX_XDP_NODES };
    let Ok(doc) = crate::xml::Document::parse_with_options(xdp, opts) else { return false };
    let root = doc.root_element();
    /// `n`'s first child element named `name` (any namespace).
    fn child<'a>(n: crate::xml::Node<'a>, name: &str) -> Option<crate::xml::Node<'a>> {
        n.children().find(|c| c.is_element() && c.tag_name().name() == name)
    }
    let config = match root.tag_name().name() {
        "config" => Some(root),
        "xdp" => child(root, "config"),
        _ => None,
    };
    config
        .and_then(|c| child(c, "acrobat"))
        .and_then(|a| child(a, "acrobat7"))
        .and_then(|a| child(a, "dynamicRender"))
        .and_then(|d| d.text())
        .is_some_and(|t| t.trim() == "required")
}

/// Whether the AcroForm holds a signed signature field (`/FT /Sig` with a value), looked for at
/// most 32 levels deep and among at most 10 000 fields. A form whose fields go past either limit
/// counts as signed: what wasn't looked at may be, and laying a signed form out would change
/// what was signed.
pub(crate) fn has_signature(doc: &Document) -> bool {
    let Some(root) = doc.root() else { return false };
    let catalog = doc.get(root);
    let Some(acro) = catalog.as_dict().and_then(|c| c.get(b"AcroForm")).map(|a| doc.resolve(a)) else { return false };
    let Some(fields) = acro.as_dict().and_then(|a| a.get(b"Fields")).map(|f| doc.resolve(f)) else { return false };
    let Some(fields) = fields.as_array() else { return false };
    // (field, inherited field type, depth)
    let mut todo: Vec<(Object, bool, usize)> = fields.iter().map(|f| (f.clone(), false, 0)).collect();
    let mut seen = std::collections::HashSet::new();
    let mut budget = 10_000usize;
    while let Some((f, sig_above, depth)) = todo.pop() {
        if budget == 0 || depth > 32 {
            return true;
        }
        if f.as_ref().is_some_and(|r| !seen.insert(r)) {
            continue;
        }
        budget -= 1;
        let f = doc.resolve(&f);
        let Some(d) = f.as_dict() else { continue };
        let sig = d.name(b"FT").map_or(sig_above, |t| t == b"Sig");
        if sig && d.get(b"V").is_some_and(|v| !matches!(&*doc.resolve(v), Object::Null)) {
            return true;
        }
        if let Some(kids) = d.get(b"Kids").map(|k| doc.resolve(k))
            && let Some(kids) = kids.as_array()
        {
            todo.extend(kids.iter().map(|k| (k.clone(), sig, depth + 1)));
        }
    }
    false
}

/// A packet whose text has a bare `&` ("Humanitarian & Compassionate" in a filled form's data) is not well-formed XML,
/// though Adobe's own reader takes it: such a `&` becomes `&amp;`, leaving CDATA, comments and processing
/// instructions as they are.
/// `Err` as soon as the repaired text would pass `limit` bytes, before it is built.
pub(crate) fn repair_ampersands(text: String, limit: usize) -> Result<String, XfaError> {
    // only the five predefined entities and numeric references are references; anything else is text
    let valid_reference = |rest: &str| -> bool {
        // the `;` must come within the longest name (32), so a text full of `&` is not searched to its end each time
        let Some(end) = rest.bytes().take(33).position(|b| b == b';').filter(|e| *e > 1) else { return false };
        let name = &rest[1..end];
        match name.strip_prefix('#') {
            Some(num) => {
                // XML takes a lowercase `x` only, and a code point that is a legal `Char`
                let (digits, radix) = num.strip_prefix('x').map_or((num, 10), |hex| (hex, 16));
                let code = if digits.chars().all(|c| c.is_digit(radix)) { u32::from_str_radix(digits, radix).ok() } else { None };
                code.and_then(char::from_u32)
                    .is_some_and(|c| matches!(c, '\t' | '\n' | '\r' | '\u{20}'..='\u{D7FF}' | '\u{E000}'..='\u{FFFD}' | '\u{10000}'..))
            }
            None => matches!(name, "lt" | "gt" | "amp" | "quot" | "apos"),
        }
    };
    if !text.contains('&') {
        return Ok(text);
    }
    let mut out = String::with_capacity(text.len() + 16);
    let mut rest = text.as_str();
    let mut changed = false;
    while let Some(at) = rest.find(['&', '<']) {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        if let Some(inner) = rest.strip_prefix("<![CDATA[") {
            let len = inner.find("]]>").map_or(rest.len(), |e| e + "<![CDATA[".len() + 3);
            out.push_str(&rest[..len]);
            rest = &rest[len..];
        } else if rest.starts_with("<!--") {
            let len = rest.find("-->").map_or(rest.len(), |e| e + 3);
            out.push_str(&rest[..len]);
            rest = &rest[len..];
        } else if rest.starts_with("<?") {
            // a processing instruction, where a literal `&` is legal
            let len = rest.find("?>").map_or(rest.len(), |e| e + 2);
            out.push_str(&rest[..len]);
            rest = &rest[len..];
        } else if rest.starts_with('&') {
            if valid_reference(rest) {
                out.push('&');
            } else {
                // the text built so far, this `&amp;` and what is left: the repaired text is at least this long
                if out.len() + "&amp;".len() + rest.len() - 1 > limit {
                    return Err(XfaError::TooLarge(format!("escaping the bare ampersands of the XFA packets takes them past {limit} bytes")));
                }
                out.push_str("&amp;");
                changed = true;
            }
            rest = &rest[1..];
        } else {
            out.push('<');
            rest = &rest[1..];
        }
    }
    out.push_str(rest);
    Ok(if changed { out } else { text })
}

/// Read the XFA packets, if the document has any.
pub fn read_packets(doc: &Document) -> Result<Option<Packets>, XfaError> {
    let Some(root) = doc.root() else { return Ok(None) };
    let catalog = doc.get(root);
    let Some(acro) = catalog.as_dict().and_then(|c| c.get(b"AcroForm")).map(|a| doc.resolve(a)) else { return Ok(None) };
    let Some(acro) = acro.as_dict() else { return Ok(None) };
    let Some(xfa) = acro.get(b"XFA").map(|x| doc.resolve(x)) else { return Ok(None) };
    // `/NeedsRendering` is a catalog entry (ISO 32000-1 Table 28); some producers put it on
    // the form dictionary, so look there too.
    let bool_of = |v: Option<&Object>| match v.map(|v| doc.resolve(v)).as_deref() {
        Some(Object::Bool(b)) => Some(*b),
        _ => None,
    };
    let needs_rendering = bool_of(catalog.as_dict().and_then(|c| c.get(b"NeedsRendering"))).or_else(|| bool_of(acro.get(b"NeedsRendering")));
    let has_fields = acro.get(b"Fields").map(|f| doc.resolve(f)).and_then(|f| f.as_array().map(|a| !a.is_empty())).unwrap_or(false);
    let mut total = 0usize;
    // A stream listed again adds nothing but another decode, which may cost far more than the
    // bytes it yields (a Flate stream of hex whitespace).
    let mut seen = std::collections::HashSet::new();
    // One decoding allowance for every packet, charged for what each filter stage produced (a
    // stage a later one shrinks included): a fresh MAX_XDP per stream let many packets of
    // compressed bulk that decode to little cost far more than the packets kept.
    let mut budget = pdfcraft_cos::DecodeBudget::new(MAX_DECODE_WORK, 0);
    let mut read = |o: &Object| -> Result<Option<String>, XfaError> {
        if o.as_ref().is_some_and(|r| !seen.insert(r)) {
            return Ok(None);
        }
        let s = doc.resolve(o);
        let Object::Stream(s) = &*s else { return Ok(None) };
        let bytes = budget.decode_within(s, MAX_XDP)?;
        total = total.saturating_add(bytes.len());
        if total > MAX_XDP {
            return Err(XfaError::TooLarge("the XFA packets are larger than 64 MB".into()));
        }
        Ok(Some(repair_ampersands(to_text(&bytes), MAX_TEMPLATE_TEXT)?))
    };
    let mut xdp = String::new();
    match &*xfa {
        Object::Array(items) => {
            let mut template = None;
            let mut i = 0;
            while i < items.len() {
                let name = items.get(i).and_then(|n| n.as_string()).map(|s| s.to_text());
                let stream = if name.is_some() { items.get(i + 1) } else { items.get(i) };
                if let Some(o) = stream
                    && let Some(text) = read(o)?
                {
                    // The text and its newline, checked before either is kept.
                    check_text(xdp.len().saturating_add(text.len()).saturating_add(1))?;
                    if name.as_deref() == Some("template") {
                        template = Some(text.clone());
                    }
                    xdp.push_str(&text);
                    xdp.push('\n');
                }
                i += if name.is_some() { 2 } else { 1 };
            }
            if !xdp.contains("<template") {
                xdp = template.unwrap_or_default();
            }
        }
        Object::Stream(_) => {
            xdp = read(&xfa)?.unwrap_or_default();
            check_text(xdp.len())?;
        }
        // Not a stream or an array: an XFA entry all the same, with nothing to lay out.
        _ => {}
    }
    if !xdp.contains("<template") {
        xdp.clear();
    }
    Ok(Some(Packets { xdp, needs_rendering: needs_rendering.unwrap_or(false), has_fields }))
}

#[cfg(test)]
mod repair_tests {
    use super::{MAX_TEMPLATE_TEXT, repair_ampersands};

    fn repair(text: &str) -> String {
        repair_ampersands(text.into(), MAX_TEMPLATE_TEXT).unwrap()
    }

    #[test]
    fn a_bare_ampersand_is_escaped_and_the_rest_is_left_alone() {
        assert_eq!(repair("<a>Humanitarian & Compassionate</a>"), "<a>Humanitarian &amp; Compassionate</a>");
        assert_eq!(repair("<a>x &amp; y &#xD; &#10; &lt;</a>"), "<a>x &amp; y &#xD; &#10; &lt;</a>");
        assert_eq!(repair("<a><![CDATA[ a & b ]]> c & d <!-- e & f --></a>"), "<a><![CDATA[ a & b ]]> c &amp; d <!-- e & f --></a>");
        assert_eq!(repair("<a>AT&T; R&D, &, & &nbsp; &quot;</a>"), "<a>AT&amp;T; R&amp;D, &amp;, &amp; &amp;nbsp; &quot;</a>");
        assert_eq!(repair("<a>&#38; &#x26; &amp;</a>"), "<a>&#38; &#x26; &amp;</a>");
        assert_eq!(repair("no entities"), "no entities");
        // references XML refuses are text: a capital X, a character XML forbids, digits that are not
        assert_eq!(
            repair("<a>&#X26; &#0; &#xFFFE; &#xD800; &#x110000; &#x+26; &#1a;</a>"),
            "<a>&amp;#X26; &amp;#0; &amp;#xFFFE; &amp;#xD800; &amp;#x110000; &amp;#x+26; &amp;#1a;</a>"
        );
        assert_eq!(repair("<a>&#9; &#x10FFFF; &#xe9; &#233;</a>"), "<a>&#9; &#x10FFFF; &#xe9; &#233;</a>");
        // an unterminated CDATA section or comment runs to the end and stays as it is
        assert_eq!(repair("<a><![CDATA[ a & b"), "<a><![CDATA[ a & b");
        assert_eq!(repair("<a><!-- a & b"), "<a><!-- a & b");
        // a processing instruction may hold a literal `&`
        assert_eq!(repair("<?xml version=\"1.0\"?><a><?app a & b ?> c & d</a>"), "<?xml version=\"1.0\"?><a><?app a & b ?> c &amp; d</a>");
        assert_eq!(repair("<a><?app a & b"), "<a><?app a & b");
    }

    #[test]
    fn the_repair_stops_once_its_text_would_pass_the_limit() {
        assert_eq!(repair_ampersands("&&&&".into(), 20).unwrap(), "&amp;&amp;&amp;&amp;");
        assert!(matches!(repair_ampersands("&&&&".into(), 19), Err(crate::XfaError::TooLarge(_))));
        // text past the limit with nothing to repair is the caller's to check
        assert_eq!(repair_ampersands("&amp;".into(), 1).unwrap(), "&amp;");
        // decode holds the repair to MAX_TEMPLATE_TEXT, and fails at the first `&` that passes it
        let mut bulk = vec![b'x'; MAX_TEMPLATE_TEXT - 3];
        bulk[0] = b'&';
        assert!(matches!(super::decode(&bulk), Err(crate::XfaError::TooLarge(_))));
    }
}
