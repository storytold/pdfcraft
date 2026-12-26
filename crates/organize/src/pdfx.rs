//! The print standard a document declares (PDF/X, ISO 15930), carried into the new documents
//! Extract, Split and Combine make from its pages (#263). Apart from its pages, a PDF/X file is
//! the catalog's `/OutputIntents` (the printing condition and its ICC profile) and the version
//! it declares, in the document information (`GTS_PDFXVersion`, `GTS_PDFXConformance`,
//! `Trapped`) and in its XMP metadata (`pdfxid:`).
//!
//! The new document gets an XMP packet of its own, holding that identification and the title.
//! The source's packet is not copied: it can also claim standards the new document no longer
//! meets, such as PDF/UA when the structure tree is not copied. Combine keeps the PDF/UA part
//! when every source's tags came along (see `import::tags`) and passes it to [`carry`].

use std::collections::HashMap;

use pdfcraft_cos::{Dict, Document, ObjRef, Object, PdfString, Stream};

use crate::OrganizeError;

/// Decoding limit for an output profile or an XMP packet (ICC profiles are a few MB at most).
const MAX_DECODED: usize = 64 << 20;

fn resolve(doc: &Document, obj: &Object) -> Object {
    let mut cur = obj.clone();
    for _ in 0..16 {
        let Object::Ref(r) = cur else { break };
        cur = (*doc.get(r)).clone();
    }
    cur
}

fn dict_name(doc: &Document, d: &Dict, key: &[u8]) -> Option<Vec<u8>> {
    d.get(key).and_then(|v| resolve(doc, v).as_name().map(<[u8]>::to_vec))
}

/// What a document declares about the print standard it meets.
#[derive(Debug, Default)]
pub(crate) struct PrintStandard {
    /// The catalog's `/OutputIntents`, as written.
    intents: Option<Object>,
    /// Each output intent's type (`/S`), printing condition and decoded profile, to compare.
    conditions: Vec<(Vec<u8>, Vec<u8>, Vec<u8>)>,
    /// `GTS_PDFXVersion` ("PDF/X-4"), from the document information or else the XMP metadata.
    version: Option<String>,
    /// `GTS_PDFXConformance` ("PDF/X-1a:2001"), which PDF/X-1a and PDF/X-3 add.
    conformance: Option<String>,
    /// `Trapped`.
    trapped: Option<&'static str>,
    /// Whether the document has XMP metadata (a PDF/X-1a:2001 file, PDF 1.3, has none).
    xmp: bool,
}

impl PrintStandard {
    /// What `doc` declares.
    pub(crate) fn of(doc: &Document) -> Self {
        let catalog = doc.root().and_then(|r| resolve(doc, &Object::Ref(r)).as_dict().cloned()).unwrap_or_default();
        let intents = catalog.get(b"OutputIntents").cloned();
        let list = intents.as_ref().and_then(|o| resolve(doc, o).as_array().cloned()).unwrap_or_default();
        let conditions = list
            .iter()
            .map(|oi| {
                let oi = resolve(doc, oi);
                let d = oi.as_dict();
                let kind = d.and_then(|d| dict_name(doc, d, b"S")).unwrap_or_default();
                let id =
                    d.and_then(|d| d.get(b"OutputConditionIdentifier")).and_then(|v| resolve(doc, v).as_string().map(|s| s.to_text().into_bytes()));
                let profile = d.and_then(|d| d.get(b"DestOutputProfile")).map(|p| resolve(doc, p)).and_then(|p| match &p {
                    // Undecodable: compare the bytes as stored.
                    Object::Stream(s) => Some(s.decoded_within(MAX_DECODED).unwrap_or_else(|_| s.raw.to_vec())),
                    _ => None,
                });
                (kind, id.unwrap_or_default(), profile.unwrap_or_default())
            })
            .collect();
        let xmp = metadata(doc, &catalog);
        let declared = |info_key: &str, xmp_key: &str| {
            info_string(doc, info_key.as_bytes())
                .or_else(|| crate::info(doc, info_key))
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
                .or_else(|| xmp.as_deref().and_then(|x| xmp_value(x, xmp_key)))
        };
        let trapped = info_trapped(doc).or_else(|| xmp.as_deref().and_then(|x| xmp_value(x, "pdf:Trapped")).and_then(|t| trapped(t.as_bytes())));
        Self {
            intents,
            conditions,
            version: declared("GTS_PDFXVersion", "pdfxid:GTS_PDFXVersion"),
            conformance: declared("GTS_PDFXConformance", "pdfxid:GTS_PDFXConformance"),
            trapped,
            xmp: xmp.is_some(),
        }
    }

    /// Whether the document declares output intents (its printing condition and profile).
    pub(crate) fn declares_output_intents(&self) -> bool {
        self.intents.is_some()
    }

    /// Whether `other` declares the same standard: the same version and trapping, and the same
    /// output intents (type, printing condition and profile).
    pub(crate) fn same_as(&self, other: &Self) -> bool {
        self.conditions == other.conditions && self.version == other.version && self.conformance == other.conformance && self.trapped == other.trapped
    }
}

/// Give `dst` the print standard `src` declares: its output intents, copied with their profiles
/// (through `map`, what the pages already brought along), and, for PDF/X, the document
/// information entries and the XMP metadata that identify it. The output intents are copied from
/// `src`, so a standard that declares them needs the source document (`None` otherwise).
/// `ua`: the PDF/UA identification (part, and revision when the sources give one) the new
/// document still meets, which its XMP metadata then declares too.
pub(crate) fn carry(
    dst: &mut Document,
    src: Option<&Document>,
    standard: &PrintStandard,
    map: HashMap<ObjRef, ObjRef>,
    ua: Option<&UaId>,
) -> Result<(), OrganizeError> {
    let root = dst.root().ok_or(OrganizeError::NoPageTree)?;
    if let Some(intents) = &standard.intents {
        let src = src.ok_or_else(|| OrganizeError::Invalid("the output intents' source document was not kept".into()))?;
        let copied = crate::import::copy_object(dst, src, intents, map)?;
        dst.update_dict(root, |c| c.set(b"OutputIntents".to_vec(), copied))?;
    }
    let version = standard.version.as_deref();
    if let Some(version) = version {
        crate::set_info_entry(dst, b"GTS_PDFXVersion", Some(Object::String(PdfString::text(version))))?;
        if let Some(c) = &standard.conformance {
            crate::set_info_entry(dst, b"GTS_PDFXConformance", Some(Object::String(PdfString::text(c))))?;
        }
        if let Some(t) = standard.trapped {
            crate::set_info_entry(dst, b"Trapped", Some(Object::name(t)))?;
        }
    }
    if (version.is_some() && standard.xmp) || ua.is_some() {
        let mut md = Dict::new();
        md.set(b"Type".to_vec(), Object::name("Metadata"));
        md.set(b"Subtype".to_vec(), Object::name("XML"));
        // Uncompressed, so other tools can find it.
        let m = dst.add(Object::Stream(Stream::from_raw(md, packet(dst, standard, version, ua).into_bytes())));
        dst.update_dict(root, |c| c.set(b"Metadata".to_vec(), Object::Ref(m)))?;
    }
    Ok(())
}

/// The XMP packet identifying `doc` as `version` (PDF/X, with its trapping) and as `ua` (PDF/UA),
/// with its title.
fn packet(doc: &Document, standard: &PrintStandard, version: Option<&str>, ua: Option<&UaId>) -> String {
    let mut props = String::new();
    if let Some(t) = crate::info(doc, "Title").filter(|t| !t.trim().is_empty()) {
        props.push_str(&format!("   <dc:title><rdf:Alt><rdf:li xml:lang=\"x-default\">{}</rdf:li></rdf:Alt></dc:title>\n", esc(&t)));
    }
    if let Some(version) = version {
        if let Some(t) = standard.trapped {
            props.push_str(&format!("   <pdf:Trapped>{t}</pdf:Trapped>\n"));
        }
        props.push_str(&format!("   <pdfxid:GTS_PDFXVersion>{}</pdfxid:GTS_PDFXVersion>\n", esc(version)));
        if let Some(c) = &standard.conformance {
            props.push_str(&format!("   <pdfxid:GTS_PDFXConformance>{}</pdfxid:GTS_PDFXConformance>\n", esc(c)));
        }
    }
    if let Some(ua) = ua {
        props.push_str(&format!("   <pdfuaid:part>{}</pdfuaid:part>\n", esc(&ua.part)));
        // PDF/UA-2 identifies the revision too: a part without it is an incomplete claim.
        if let Some(rev) = &ua.rev {
            props.push_str(&format!("   <pdfuaid:rev>{}</pdfuaid:rev>\n", esc(rev)));
        }
    }
    let ua_ns = if ua.is_some() { "\n    xmlns:pdfuaid=\"http://www.aiim.org/pdfua/ns/id/\"" } else { "" };
    format!(
        "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n\
<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\n\
 <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n\
  <rdf:Description rdf:about=\"\"\n\
    xmlns:dc=\"http://purl.org/dc/elements/1.1/\"\n\
    xmlns:pdf=\"http://ns.adobe.com/pdf/1.3/\"\n\
    xmlns:pdfxid=\"http://www.npes.org/pdfx/ns/id/\"{ua_ns}>\n\
{props}  </rdf:Description>\n\
 </rdf:RDF>\n\
</x:xmpmeta>\n\
<?xpacket end=\"w\"?>"
    )
}

/// A string entry from `/Info`, resolving chained indirect references.
fn info_string(doc: &Document, key: &[u8]) -> Option<String> {
    let info = resolve(doc, doc.trailer().get(b"Info")?);
    let v = resolve(doc, info.as_dict()?.get(key)?);
    v.as_string().map(|s| s.to_text())
}

/// The document information's `/Trapped` (a name, or a string in older files).
fn info_trapped(doc: &Document) -> Option<&'static str> {
    let info = resolve(doc, doc.trailer().get(b"Info")?);
    let v = resolve(doc, info.as_dict()?.get(b"Trapped")?);
    match &v {
        Object::Name(n) => trapped(n),
        Object::String(s) => trapped(s.to_text().as_bytes()),
        _ => None,
    }
}

fn trapped(v: &[u8]) -> Option<&'static str> {
    match v {
        b"True" => Some("True"),
        b"False" => Some("False"),
        b"Unknown" => Some("Unknown"),
        _ => None,
    }
}

/// A document's PDF/UA identification (ISO 14289): its part and the revision year of that part
/// (`pdfuaid:rev`, which PDF/UA-2 requires).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct UaId {
    pub(crate) part: String,
    pub(crate) rev: Option<String>,
}

impl UaId {
    /// What `doc`'s XMP metadata (named by its `catalog`) declares in the PDF/UA namespace, under
    /// whatever prefix, if it declares a part. A part 2
    /// claim without its revision is incomplete, so it counts as none.
    pub(crate) fn of(doc: &Document, catalog: &Dict) -> Option<UaId> {
        let xmp = metadata(doc, catalog)?;
        let xmp = without_comments(&xmp);
        let part = ua_value(&xmp, "part")?;
        let rev = ua_value(&xmp, "rev");
        if part == "2" && !rev.as_deref().is_some_and(|r| r.len() == 4 && r.bytes().all(|b| b.is_ascii_digit())) {
            return None;
        }
        Some(UaId { part, rev })
    }
}

/// The catalog's XMP metadata, as text.
fn metadata(doc: &Document, catalog: &Dict) -> Option<String> {
    match resolve(doc, catalog.get(b"Metadata")?) {
        Object::Stream(s) => s.decoded_within(MAX_DECODED).ok().map(|b| String::from_utf8_lossy(&b).into_owned()),
        _ => None,
    }
}

/// The PDF/UA identification's XML namespace.
const UA_NAMESPACE: &str = "http://www.aiim.org/pdfua/ns/id/";

/// `xmp` without its XML comments, whose text is no property.
fn without_comments(xmp: &str) -> String {
    let mut out = String::with_capacity(xmp.len());
    let mut rest = xmp;
    while let Some(start) = rest.find("<!--") {
        out.push_str(rest.get(..start).unwrap_or_default());
        // An unclosed comment runs to the end.
        rest = rest.get(start + 4..).and_then(|r| r.find("-->").and_then(|end| r.get(end + 3..))).unwrap_or_default();
    }
    out.push_str(rest);
    out
}

/// The prefixes `xmp` binds to the namespace `uri` (`xmlns:prefix="uri"`). A prefix it also binds
/// to another namespace, which this does not follow by element, is left out: it names no property
/// for certain.
fn prefixes_of(xmp: &str, uri: &str) -> Vec<String> {
    let mut bound: Vec<(String, String)> = Vec::new();
    for (i, _) in xmp.match_indices("xmlns:") {
        if !xmp.get(..i).and_then(|b| b.chars().next_back()).is_some_and(char::is_whitespace) {
            continue;
        }
        let Some(rest) = xmp.get(i + "xmlns:".len()..) else { continue };
        let Some(eq) = rest.find('=') else { continue };
        let prefix = rest.get(..eq).map(str::trim_end).unwrap_or_default();
        if prefix.is_empty() || !prefix.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.')) {
            continue;
        }
        let Some(value) = rest.get(eq + 1..).map(str::trim_start) else { continue };
        let Some(quote) = value.chars().next().filter(|q| matches!(q, '"' | '\'')) else { continue };
        let Some(value) = value.get(quote.len_utf8()..).and_then(|v| v.find(quote).and_then(|end| v.get(..end))) else { continue };
        bound.push((prefix.to_string(), unescape(value)));
    }
    let mut found: Vec<String> = Vec::new();
    for (prefix, value) in &bound {
        if value == uri && !found.contains(prefix) && bound.iter().all(|(p, v)| p != prefix || v == uri) {
            found.push(prefix.clone());
        }
    }
    found
}

/// The PDF/UA identification property `local` (`part` or `rev`) of `xmp`, whatever prefix the
/// packet binds to the PDF/UA namespace.
fn ua_value(xmp: &str, local: &str) -> Option<String> {
    prefixes_of(xmp, UA_NAMESPACE).iter().find_map(|prefix| xmp_value(xmp, &format!("{prefix}:{local}")))
}

/// A simple XMP property, written as an attribute (`pdfxid:GTS_PDFXVersion="PDF/X-4"`) or as an
/// element (`<pdfxid:GTS_PDFXVersion>PDF/X-4</pdfxid:GTS_PDFXVersion>`).
/// XML allows white space around an attribute's `=`.
fn xmp_value(xmp: &str, key: &str) -> Option<String> {
    for (i, _) in xmp.match_indices(key) {
        // The whole name, not the end of a longer one.
        if !xmp.get(..i).and_then(|b| b.chars().next_back()).is_some_and(char::is_whitespace) {
            continue;
        }
        let Some(rest) = xmp.get(i + key.len()..).map(str::trim_start) else { continue };
        let Some(rest) = rest.strip_prefix('=').map(str::trim_start) else { continue };
        let Some(quote) = rest.chars().next().filter(|q| matches!(q, '"' | '\'')) else { continue };
        let rest = rest.get(quote.len_utf8()..)?;
        return rest.find(quote).and_then(|end| rest.get(..end)).map(unescape).filter(|v| !v.is_empty());
    }
    let open = format!("<{key}>");
    let rest = xmp.get(xmp.find(&open)? + open.len()..)?;
    let value = rest.get(..rest.find(&format!("</{key}>"))?)?;
    Some(unescape(value.trim())).filter(|v| !v.is_empty())
}

/// Decode one layer of XML entities with bounded lookahead, retaining malformed text.
fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find('&') {
        out.push_str(rest.get(..i).unwrap_or_default());
        let after = rest.get(i..).unwrap_or_default();
        let Some(semi) = after.bytes().take(13).position(|b| b == b';') else {
            out.push('&');
            rest = after.get(1..).unwrap_or_default();
            continue;
        };
        let entity = after.get(1..semi).unwrap_or_default();
        let c = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => entity
                .strip_prefix("#x")
                .or_else(|| entity.strip_prefix("#X"))
                .and_then(|h| u32::from_str_radix(h, 16).ok())
                .or_else(|| entity.strip_prefix('#').and_then(|d| d.parse().ok()))
                .and_then(char::from_u32),
        };
        match c {
            Some(c) => {
                out.push(c);
                rest = after.get(semi + 1..).unwrap_or_default();
            }
            None => {
                out.push('&');
                rest = after.get(1..).unwrap_or_default();
            }
        }
    }
    out.push_str(rest);
    out
}

/// `s` as XML text: markup escaped, and characters XML 1.0 does not allow left out.
pub(crate) fn esc(s: &str) -> String {
    s.chars()
        .filter(|c| (!c.is_control() || matches!(c, '\t' | '\n' | '\r')) && !matches!(c, '\u{FFFE}' | '\u{FFFF}'))
        .collect::<String>()
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unescape_large_unterminated_entity_sequences() {
        // No timing assertion: the regression is exercised under the test runner's timeout.
        let text = "&".repeat(4 * 1024 * 1024);
        assert_eq!(unescape(&text), text);
        assert_eq!(unescape(&(text.clone() + ";")), text + ";");
    }

    #[test]
    fn unescape_preserves_bounds_and_utf8() {
        assert_eq!(unescape("&#0000000065;"), "A");
        assert_eq!(unescape("&#00000000065;"), "&#00000000065;");
        assert_eq!(unescape("&aaaaaaaaaaé;&amp; &#x1F600; &#xD800;"), "&aaaaaaaaaaé;& 😀 &#xD800;");
    }

    #[test]
    fn unescape_does_not_double_decode_amp_sequences_and_handles_numeric_entities() {
        assert_eq!(unescape("PDF/X &amp;lt;4&amp;gt; &#65;&#x42;"), "PDF/X &lt;4&gt; AB");
    }

    #[test]
    fn print_standard_normalizes_utf16be_condition_and_trapped_and_resolves_indirect_fields() {
        let mut doc1 = Document::new_empty();
        let s_name = doc1.add(Object::Name(b"GTS_PDFX".to_vec()));
        let mut oi1 = Dict::new();
        oi1.set(b"S".to_vec(), Object::Ref(s_name));
        oi1.set(b"OutputConditionIdentifier".to_vec(), Object::String(PdfString::literal(b"FOGRA39".to_vec())));
        let oi1_ref = doc1.add(Object::Dict(oi1));
        let oi1_hop = doc1.add(Object::Ref(oi1_ref));
        let intents1_ref = doc1.add(Object::Array(vec![Object::Ref(oi1_hop)]));
        let intents1_hop = doc1.add(Object::Ref(intents1_ref));
        let root1 = doc1.root().expect("root1");
        doc1.update_dict(root1, |c| {
            c.set(b"OutputIntents".to_vec(), Object::Ref(intents1_hop));
        })
        .expect("set OutputIntents");
        let mut info1 = Dict::new();
        info1.set(b"GTS_PDFXVersion".to_vec(), Object::String(PdfString::text("PDF/X-4")));
        // UTF-16BE "True"
        info1.set(b"Trapped".to_vec(), Object::String(PdfString::literal(vec![0xFE, 0xFF, 0x00, b'T', 0x00, b'r', 0x00, b'u', 0x00, b'e'])));
        let info1_ref = doc1.add(Object::Dict(info1));
        let info1_hop = doc1.add(Object::Ref(info1_ref));
        doc1.trailer_mut().set(b"Info".to_vec(), Object::Ref(info1_hop));

        let mut doc2 = Document::new_empty();
        let mut oi2 = Dict::new();
        oi2.set(b"S".to_vec(), Object::Name(b"GTS_PDFX".to_vec()));
        // UTF-16BE "FOGRA39"
        oi2.set(
            b"OutputConditionIdentifier".to_vec(),
            Object::String(PdfString::literal(vec![0xFE, 0xFF, 0x00, b'F', 0x00, b'O', 0x00, b'G', 0x00, b'R', 0x00, b'A', 0x00, b'3', 0x00, b'9'])),
        );
        let root2 = doc2.root().expect("root2");
        doc2.update_dict(root2, |c| {
            c.set(b"OutputIntents".to_vec(), Object::Array(vec![Object::Dict(oi2)]));
        })
        .expect("set OutputIntents 2");
        let mut info2 = Dict::new();
        info2.set(b"GTS_PDFXVersion".to_vec(), Object::String(PdfString::text("PDF/X-4")));
        info2.set(b"Trapped".to_vec(), Object::Name(b"True".to_vec()));
        let info2_ref = doc2.add(Object::Dict(info2));
        doc2.trailer_mut().set(b"Info".to_vec(), Object::Ref(info2_ref));

        let std1 = PrintStandard::of(&doc1);
        let std2 = PrintStandard::of(&doc2);
        assert_eq!(std1.trapped, Some("True"));
        assert!(std1.same_as(&std2), "equivalent PDFDocEncoding and UTF-16BE OutputConditionIdentifier/Trapped must match");
    }

    #[test]
    fn print_standard_terminates_on_cyclic_output_intents_ref() {
        let mut doc = Document::new_empty();
        let a = doc.add(Object::Null);
        let b = doc.add(Object::Ref(a));
        doc.set(a, Object::Ref(b));
        let root = doc.root().expect("root");
        doc.update_dict(root, |c| {
            c.set(b"OutputIntents".to_vec(), Object::Ref(a));
        })
        .expect("set cyclic OutputIntents");
        let std = PrintStandard::of(&doc);
        assert!(std.conditions.is_empty());
    }
}
