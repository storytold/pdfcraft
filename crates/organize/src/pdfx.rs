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
/// Most output intents read: each may carry a profile of [`MAX_DECODED`] bytes, decoded and
/// kept to compare; a real file declares one or two.
const MAX_INTENTS: usize = 8;

/// What a document declares about the print standard it meets.
#[derive(Debug, Default)]
pub(crate) struct PrintStandard {
    /// The catalog's `/OutputIntents`, as written.
    intents: Option<Object>,
    /// Each output intent's type (`/S`), printing condition and decoded profile, to compare.
    conditions: Vec<(Vec<u8>, Vec<u8>, Vec<u8>)>,
    /// A digest of the distinct intents past [`MAX_INTENTS`] (their type, printing condition and
    /// profile bytes as stored, not decoded), with their count: `conditions` holds only the first
    /// ones, and this stands for the rest when comparing.
    rest: Option<u64>,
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
        let catalog = doc.root().and_then(|r| doc.get(r).as_dict().cloned()).unwrap_or_default();
        let intents = catalog.get(b"OutputIntents").cloned();
        let list = intents.as_ref().and_then(|o| doc.resolve(o).as_array().cloned()).unwrap_or_default();
        let mut seen = std::collections::HashSet::new();
        // One intent object listed again is the same declaration: read it once.
        let mut distinct = list.iter().filter(|oi| oi.as_ref().is_none_or(|r| seen.insert(r)));
        let conditions: Vec<_> = distinct
            .by_ref()
            .take(MAX_INTENTS)
            .map(|oi| {
                let oi = doc.resolve(oi);
                let d = oi.as_dict();
                let kind = d.and_then(|d| d.name(b"S")).unwrap_or_default().to_vec();
                let id = d.and_then(|d| d.get(b"OutputConditionIdentifier")).and_then(|v| doc.resolve(v).as_string().map(|s| s.bytes.clone()));
                let profile = d.and_then(|d| d.get(b"DestOutputProfile")).map(|p| doc.resolve(p)).and_then(|p| match &*p {
                    // Undecodable: compare the bytes as stored.
                    Object::Stream(s) => Some(s.decoded_within(MAX_DECODED).unwrap_or_else(|_| s.raw.to_vec())),
                    _ => None,
                });
                (kind, id.unwrap_or_default(), profile.unwrap_or_default())
            })
            .collect();
        let rest = rest_digest(doc, distinct);
        let xmp = metadata(doc, &catalog);
        let declared = |info_key: &str, xmp_key: &str| {
            crate::info(doc, info_key)
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
                .or_else(|| xmp.as_deref().and_then(|x| xmp_value(x, xmp_key)))
        };
        let trapped = info_trapped(doc).or_else(|| xmp.as_deref().and_then(|x| xmp_value(x, "pdf:Trapped")).and_then(|t| trapped(t.as_bytes())));
        Self {
            intents,
            conditions,
            rest,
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
    /// Past [`MAX_INTENTS`] the intents are compared by a digest of their stored bytes.
    pub(crate) fn same_as(&self, other: &Self) -> bool {
        self.conditions == other.conditions
            && self.rest == other.rest
            && self.version == other.version
            && self.conformance == other.conformance
            && self.trapped == other.trapped
    }
}

/// A digest of the output intents `rest` still lists past [`MAX_INTENTS`], or none when there are
/// none. Each profile's stored bytes are hashed without decoding, so the work is bounded by the
/// file's size.
fn rest_digest<'a>(doc: &Document, rest: impl Iterator<Item = &'a Object>) -> Option<u64> {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    let mut count = 0usize;
    for oi in rest {
        count += 1;
        let oi = doc.resolve(oi);
        let d = oi.as_dict();
        d.and_then(|d| d.name(b"S")).unwrap_or_default().hash(&mut hasher);
        d.and_then(|d| d.get(b"OutputConditionIdentifier")).and_then(|v| doc.resolve(v).as_string().map(|s| s.bytes.clone())).hash(&mut hasher);
        match d.and_then(|d| d.get(b"DestOutputProfile")).map(|p| doc.resolve(p)).as_deref() {
            Some(Object::Stream(s)) => s.raw.to_vec().hash(&mut hasher),
            _ => Vec::<u8>::new().hash(&mut hasher),
        }
    }
    (count > 0).then(|| {
        count.hash(&mut hasher);
        hasher.finish()
    })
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

/// The document information's `/Trapped` (a name, or a string in older files).
fn info_trapped(doc: &Document) -> Option<&'static str> {
    let info = doc.resolve(doc.trailer().get(b"Info")?);
    let v = doc.resolve(info.as_dict()?.get(b"Trapped")?);
    match &*v {
        Object::Name(n) => trapped(n),
        Object::String(s) => trapped(&s.bytes),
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
    match &*doc.resolve(catalog.get(b"Metadata")?) {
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

fn unescape(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&")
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
    use super::{MAX_INTENTS, PrintStandard};
    use pdfcraft_cos::{Dict, Document, Object, PdfString};

    fn with_intents(ids: &[&str]) -> Document {
        let mut doc = Document::new_empty();
        let intents = ids
            .iter()
            .map(|id| {
                let mut oi = Dict::new();
                oi.set(b"S".to_vec(), Object::name("GTS_PDFX"));
                oi.set(b"OutputConditionIdentifier".to_vec(), Object::String(PdfString::literal(id.as_bytes().to_vec())));
                Object::Ref(doc.add(Object::Dict(oi)))
            })
            .collect();
        let mut catalog = Dict::new();
        catalog.set(b"Type".to_vec(), Object::name("Catalog"));
        catalog.set(b"OutputIntents".to_vec(), Object::Array(intents));
        let catalog = doc.add(Object::Dict(catalog));
        doc.trailer_mut().set(b"Root".to_vec(), Object::Ref(catalog));
        doc
    }

    /// Two documents agreeing on the first MAX_INTENTS output intents but not on the next one
    /// don't declare the same standard; ones within the bound still compare, and identical ones past it do too.
    #[test]
    fn intents_past_the_bound_are_never_taken_for_the_same() {
        let first: Vec<String> = (0..MAX_INTENTS).map(|i| format!("cond{i}")).collect();
        let mut a_ids: Vec<&str> = first.iter().map(String::as_str).collect();
        let mut b_ids = a_ids.clone();
        a_ids.push("A");
        b_ids.push("B");
        let (a, b) = (PrintStandard::of(&with_intents(&a_ids)), PrintStandard::of(&with_intents(&b_ids)));
        assert!(!a.same_as(&b));
        assert!(a.same_as(&PrintStandard::of(&with_intents(&a_ids))));
        let within: Vec<&str> = first.iter().map(String::as_str).collect();
        assert!(PrintStandard::of(&with_intents(&within)).same_as(&PrintStandard::of(&with_intents(&within))));
    }
}
