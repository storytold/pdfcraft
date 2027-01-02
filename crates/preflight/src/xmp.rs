//! XMP metadata for PDF/A: the identification schema and the document information, kept
//! consistent (ISO 19005-2 §6.6).

use pdfcraft_cos::Document;

/// The largest XMP packet read; a larger one is treated as missing.
pub(crate) const MAX_XMP_BYTES: usize = 8 * 1024 * 1024;
/// Namespace URIs of the PDF/A and PDF/UA identification schemas.
pub(crate) const PDFA_ID: &str = "http://www.aiim.org/pdfa/ns/id/";
pub(crate) const PDFUA_ID: &str = "http://www.aiim.org/pdfua/ns/id/";

/// Read an identification property by its expanded XML name, not its arbitrary prefix. A packet
/// that is not well-formed XML (an undeclared prefix, an illegal character) or is too deep or wide
/// to parse safely is read by the conventional prefix (`pdfaid:`, `pdfuaid:`) instead, as before.
pub(crate) fn identifier(xmp: &str, namespace: &str, local: &str) -> Option<String> {
    if xmp.len() > MAX_XMP_BYTES {
        return None;
    }
    match parsed_identifier(xmp, namespace, local) {
        Ok(found) => found,
        Err(()) => {
            let prefix = match namespace {
                PDFA_ID => "pdfaid",
                PDFUA_ID => "pdfuaid",
                _ => return None,
            };
            value(xmp, &format!("{prefix}:{local}"))
        }
    }
}

/// Namespace scope tracking for `craft_xml::El` trees.
#[derive(Clone)]
pub(crate) struct NsScope<'a>(Vec<(&'a str, &'a str)>);

impl<'a> NsScope<'a> {
    pub(crate) fn root() -> Self {
        Self(vec![("xml", "http://www.w3.org/XML/1998/namespace")])
    }

    pub(crate) fn child(&self, el: &'a craft_xml::El) -> Self {
        let mut next = self.0.clone();
        next.extend(el.ns_decls());
        Self(next)
    }

    pub(crate) fn el_ns(&self, el: &craft_xml::El) -> Option<&'a str> {
        let prefix = el.prefix();
        self.0.iter().rfind(|(p, _)| *p == prefix).map(|(_, u)| *u).filter(|u| !u.is_empty())
    }

    pub(crate) fn attr_ns(&self, attr_name: &str) -> Option<&'a str> {
        let (prefix, _) = attr_name.split_once(':')?;
        if prefix == "xmlns" {
            return None;
        }
        self.0.iter().rfind(|(p, _)| *p == prefix).map(|(_, u)| *u).filter(|u| !u.is_empty())
    }

    pub(crate) fn attr(&self, el: &'a craft_xml::El, ns: &str, local: &str) -> Option<&'a str> {
        el.attrs.iter().find_map(|(k, v)| {
            let (_, l) = k.split_once(':')?;
            (l == local && self.attr_ns(k) == Some(ns)).then_some(v.as_str())
        })
    }

    pub(crate) fn is(&self, el: &craft_xml::El, ns: &str, local: &str) -> bool {
        el.local() == local && self.el_ns(el) == Some(ns)
    }
}

/// `xmp` parsed within the depth, attribute and node limits; `None` when it can't be.
pub(crate) fn parse(xmp: &str) -> Option<craft_xml::El> {
    if !xml_limits_ok(xmp) {
        return None;
    }
    let options = craft_xml::Options { doctype: craft_xml::Doctype::Reject, ..craft_xml::Options::default() }
        .strict()
        .with_limits(craft_xml::Limits { max_depth: 1024, max_nodes: 100_000, max_attrs_total: 100_000, ..craft_xml::Limits::DEFAULT });
    options.parse(xmp.as_bytes()).ok()
}

/// [`identifier`] through an XML parser; `Err` when the packet can't be parsed within the limits.
fn parsed_identifier(xmp: &str, namespace: &str, local: &str) -> Result<Option<String>, ()> {
    fn walk<'a>(el: &'a craft_xml::El, parent: &NsScope<'a>, namespace: &str, local: &str) -> Result<Option<String>, ()> {
        let scope = parent.child(el);
        let el_prefix = el.prefix();
        if !el_prefix.is_empty() && el_prefix != "xml" && scope.el_ns(el).is_none() {
            return Err(());
        }
        for (k, _) in &el.attrs {
            if let Some((prefix, _)) = k.split_once(':')
                && !matches!(prefix, "xml" | "xmlns")
                && scope.attr_ns(k).is_none()
            {
                return Err(());
            }
        }
        if let Some(value) = scope.attr(el, namespace, local) {
            return Ok(Some(value.trim().to_owned()));
        }
        if scope.is(el, namespace, local) {
            return Ok(Some(el.text().trim().to_owned()));
        }
        for child in el.elements() {
            if let Some(found) = walk(child, &scope, namespace, local)? {
                return Ok(Some(found));
            }
        }
        Ok(None)
    }
    let root = parse(xmp).ok_or(())?;
    walk(&root, &NsScope::root(), namespace, local)
}

/// Reject deep XML and start tags with too many attributes before parsing.
/// Each unquoted `=` in a valid start tag introduces an attribute, including namespace bindings.
/// Every `b[i]` and `hay[p..]` below is guarded by `i < b.len()` / `p < hay.len()`.
fn xml_limits_ok(text: &str) -> bool {
    fn find(hay: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
        (from..hay.len()).find(|&p| hay[p..].starts_with(needle))
    }
    let b = text.as_bytes();
    let (mut i, mut depth, mut total_attributes) = (0usize, 0usize, 0usize);
    while i < b.len() {
        if b[i] != b'<' {
            i += 1;
        } else if b[i..].starts_with(b"<!--") {
            i = find(b, i + 4, b"-->").map_or(b.len(), |p| p + 3);
        } else if b[i..].starts_with(b"<![CDATA[") {
            i = find(b, i + 9, b"]]>").map_or(b.len(), |p| p + 3);
        } else if b[i..].starts_with(b"<?") {
            i = find(b, i + 2, b"?>").map_or(b.len(), |p| p + 2);
        } else if b[i..].starts_with(b"<!") {
            i = find(b, i + 2, b">").map_or(b.len(), |p| p + 1);
        } else if b[i..].starts_with(b"</") {
            depth = depth.saturating_sub(1);
            i = find(b, i + 2, b">").map_or(b.len(), |p| p + 1);
        } else {
            depth += 1;
            if depth > 1024 {
                return false;
            }
            // Skip the rest of the start tag, over any quoted attribute value, and remember its last
            // significant byte: a tag that ends in `/` closes itself, so it is one level deep while it
            // is read rather than a level left open.
            i += 1;
            let mut quote = 0u8;
            let mut last = 0u8;
            let mut attributes = 0usize;
            while i < b.len() {
                let c = b[i];
                if quote != 0 {
                    if c == quote {
                        quote = 0;
                    }
                } else if c == b'"' || c == b'\'' {
                    quote = c;
                } else if c == b'>' {
                    i += 1;
                    break;
                } else if c == b'=' {
                    attributes += 1;
                    total_attributes += 1;
                    if attributes > 128 || total_attributes > 4096 {
                        return false;
                    }
                    last = c;
                } else if !c.is_ascii_whitespace() {
                    last = c;
                }
                i += 1;
            }
            if last == b'/' {
                depth -= 1;
            }
        }
    }
    true
}

/// The value of a simple XMP property, written either as an attribute (`pdfaid:part="2"`) or
/// as an element (`<pdfaid:part>2</pdfaid:part>`, or inside an `rdf:Alt`/`rdf:Seq`).
pub fn value(xmp: &str, key: &str) -> Option<String> {
    let attr = format!("{key}=\"");
    if let Some(i) = xmp.find(&attr) {
        let rest = &xmp[i + attr.len()..];
        return rest.find('"').map(|e| unescape(&rest[..e]));
    }
    let attr1 = format!("{key}='");
    if let Some(i) = xmp.find(&attr1) {
        let rest = &xmp[i + attr1.len()..];
        return rest.find('\'').map(|e| unescape(&rest[..e]));
    }
    let open = format!("<{key}>");
    let close = format!("</{key}>");
    let start = xmp.find(&open)? + open.len();
    let end = start + xmp[start..].find(&close)?;
    let inner = &xmp[start..end];
    // rdf:Alt / rdf:Seq: the first rdf:li.
    if let Some(li) = inner.find("<rdf:li") {
        let s = li + inner[li..].find('>')? + 1;
        let e = s + inner[s..].find("</rdf:li>")?;
        return Some(unescape(inner[s..e].trim()));
    }
    Some(unescape(inner.trim()))
}

fn unescape(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&")
}

/// Escapes `s` for XML text, dropping the characters XML 1.0 forbids (C0 controls other than tab,
/// line feed and carriage return, and U+FFFE/U+FFFF).
fn esc(s: &str) -> String {
    s.chars()
        .filter(|c| (*c >= '\u{20}' || matches!(c, '\t' | '\n' | '\r')) && !matches!(c, '\u{FFFE}' | '\u{FFFF}'))
        .collect::<String>()
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn parse_two_digits(s: &str) -> Option<u32> {
    if s.len() == 2 && s.bytes().all(|b| b.is_ascii_digit()) { s.parse().ok() } else { None }
}

fn parse_tz_offset(rest: &str) -> Option<(u32, u32)> {
    if let Some((h, m)) = rest.split_once('\'') {
        if m.is_empty() {
            return Some((parse_two_digits(h)?, 0));
        }
        let m = m.strip_suffix('\'').unwrap_or(m);
        return Some((parse_two_digits(h)?, parse_two_digits(m)?));
    }
    if let Some((h, m)) = rest.split_once(':') {
        return Some((parse_two_digits(h)?, parse_two_digits(m)?));
    }
    match rest.len() {
        2 => Some((parse_two_digits(rest)?, 0)),
        4 => Some((parse_two_digits(rest.get(..2)?)?, parse_two_digits(rest.get(2..)?)?)),
        _ => None,
    }
}

fn pdf_tz(rest: &str) -> Option<String> {
    match rest {
        "" | "Z" | "Z00" | "Z00'" | "Z00'00" | "Z00'00'" => Some("Z".to_string()),
        _ => {
            let (sign, rest) = match rest.strip_prefix('+') {
                Some(r) => ('+', r),
                None => ('-', rest.strip_prefix('-')?),
            };
            let (hh, mm) = parse_tz_offset(rest)?;
            if hh > 23 || mm > 59 {
                return None;
            }
            Some(format!("{sign}{hh:02}:{mm:02}"))
        }
    }
}

/// A PDF date (`D:YYYYMMDDHHmmSSOHH'mm'`) as an XMP (ISO 8601) date.
pub fn iso_date(pdf: &str) -> Option<String> {
    let d = pdf.trim();
    let d = d.strip_prefix("D:").unwrap_or(d);
    let digit_end = d.bytes().take_while(u8::is_ascii_digit).count();
    let (digits, rest) = d.split_at_checked(digit_end)?;
    if !matches!(digits.len(), 4 | 6 | 8 | 10 | 12 | 14) {
        return None;
    }
    let part = |range: std::ops::Range<usize>, default: u32| -> Option<u32> { digits.get(range).map_or(Some(default), |s| s.parse().ok()) };
    let (y, mo, da) = (part(0..4, 0)?, part(4..6, 1)?, part(6..8, 1)?);
    let (h, mi, s) = (part(8..10, 0)?, part(10..12, 0)?, part(12..14, 0)?);
    chrono::NaiveDate::from_ymd_opt(i32::try_from(y).ok()?, mo, da)?;
    chrono::NaiveTime::from_hms_opt(h, mi, s)?;
    let tz = pdf_tz(rest)?;
    Some(format!("{y:04}-{mo:02}-{da:02}T{h:02}:{mi:02}:{s:02}{tz}"))
}

fn info(doc: &Document, key: &str) -> Option<String> {
    let i = doc.trailer().get(b"Info").map(|i| doc.resolve(i))?;
    i.as_dict()?.get(key.as_bytes()).and_then(|v| doc.resolve(v).as_string().map(|s| s.to_text())).filter(|s| !s.is_empty())
}

/// The XMP packet for `doc` declaring `level`, from its document information.
pub fn packet(doc: &Document, level: crate::Level) -> String {
    let mut props = String::new();
    if let Some(t) = info(doc, "Title") {
        props.push_str(&format!("   <dc:title><rdf:Alt><rdf:li xml:lang=\"x-default\">{}</rdf:li></rdf:Alt></dc:title>\n", esc(&t)));
    }
    if let Some(a) = info(doc, "Author") {
        props.push_str(&format!("   <dc:creator><rdf:Seq><rdf:li>{}</rdf:li></rdf:Seq></dc:creator>\n", esc(&a)));
    }
    if let Some(s) = info(doc, "Subject") {
        props.push_str(&format!("   <dc:description><rdf:Alt><rdf:li xml:lang=\"x-default\">{}</rdf:li></rdf:Alt></dc:description>\n", esc(&s)));
    }
    if let Some(k) = info(doc, "Keywords") {
        props.push_str(&format!("   <pdf:Keywords>{}</pdf:Keywords>\n", esc(&k)));
    }
    if let Some(p) = info(doc, "Producer") {
        props.push_str(&format!("   <pdf:Producer>{}</pdf:Producer>\n", esc(&p)));
    }
    if let Some(c) = info(doc, "Creator") {
        props.push_str(&format!("   <xmp:CreatorTool>{}</xmp:CreatorTool>\n", esc(&c)));
    }
    if let Some(d) = info(doc, "CreationDate").and_then(|d| iso_date(&d)) {
        props.push_str(&format!("   <xmp:CreateDate>{d}</xmp:CreateDate>\n"));
    }
    if let Some(d) = info(doc, "ModDate").and_then(|d| iso_date(&d)) {
        props.push_str(&format!("   <xmp:ModifyDate>{d}</xmp:ModifyDate>\n"));
    }
    format!(
        "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n\
<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\n\
 <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n\
  <rdf:Description rdf:about=\"\"\n\
    xmlns:dc=\"http://purl.org/dc/elements/1.1/\"\n\
    xmlns:pdf=\"http://ns.adobe.com/pdf/1.3/\"\n\
    xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\"\n\
    xmlns:pdfaid=\"http://www.aiim.org/pdfa/ns/id/\">\n\
   <pdfaid:part>{}</pdfaid:part>\n\
   <pdfaid:conformance>B</pdfaid:conformance>\n\
{props}  </rdf:Description>\n\
 </rdf:RDF>\n\
</x:xmpmeta>\n\
<?xpacket end=\"w\"?>",
        level.part()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_attribute_and_element_forms() {
        let a = "<rdf:Description pdfaid:part=\"2\" pdfaid:conformance='B'/>";
        assert_eq!(value(a, "pdfaid:part").as_deref(), Some("2"));
        assert_eq!(value(a, "pdfaid:conformance").as_deref(), Some("B"));
        let e = "<dc:title><rdf:Alt><rdf:li xml:lang=\"x-default\">A &amp; B</rdf:li></rdf:Alt></dc:title><pdfaid:part>3</pdfaid:part>";
        assert_eq!(value(e, "dc:title").as_deref(), Some("A & B"));
        assert_eq!(value(e, "pdfaid:part").as_deref(), Some("3"));
        assert_eq!(value(e, "pdfuaid:part"), None);
    }

    #[test]
    fn pdf_dates_become_iso_dates() {
        assert_eq!(iso_date("D:20240105093000+01'00'").as_deref(), Some("2024-01-05T09:30:00+01:00"));
        assert_eq!(iso_date("D:20240105").as_deref(), Some("2024-01-05T00:00:00Z"));
        assert_eq!(iso_date("D:20240105120000Z").as_deref(), Some("2024-01-05T12:00:00Z"));
        assert_eq!(iso_date("junk"), None);
    }

    #[test]
    fn pdf_dates_reject_impossible_calendar_dates_and_times() {
        assert_eq!(iso_date("D:20240229120000Z").as_deref(), Some("2024-02-29T12:00:00Z"));
        assert_eq!(iso_date("D:20000229").as_deref(), Some("2000-02-29T00:00:00Z"));
        assert_eq!(iso_date("D:2024").as_deref(), Some("2024-01-01T00:00:00Z"));
        assert_eq!(iso_date("D:202402").as_deref(), Some("2024-02-01T00:00:00Z"));
        assert_eq!(iso_date("D:20240105093000-05'30").as_deref(), Some("2024-01-05T09:30:00-05:30"));
        assert_eq!(iso_date("D:20240105120000Z00'00'").as_deref(), Some("2024-01-05T12:00:00Z"));
        assert_eq!(iso_date("D:20240105120000Z00'00").as_deref(), Some("2024-01-05T12:00:00Z"));
        assert_eq!(iso_date("D:20240105120000Z00'").as_deref(), Some("2024-01-05T12:00:00Z"));
        assert_eq!(iso_date("D:20240105120000Z00").as_deref(), Some("2024-01-05T12:00:00Z"));
        for bad in [
            "D:20230229",
            "D:20240230",
            "D:20240431",
            "D:19000229",
            "D:20241301",
            "D:20240001",
            "D:20240100",
            "D:2024023",
            "D:20240101250000Z",
            "D:20240101126000Z",
            "D:20240101120060Z",
            "D:20240101120000+25'00'",
            "D:20240101120000+01'60'",
            "D:20240101120000+1'00'",
            "D:20240101120000+",
            "D:20240101120000Z01'00'",
            "D:20240101120000Zbad",
            "D:20240101garbage",
        ] {
            assert_eq!(iso_date(bad), None, "{bad}");
        }
    }
}

#[cfg(test)]
mod limit_tests {
    use super::*;

    #[test]
    fn attribute_and_namespace_budgets_bound_parser_work() {
        let prefix = r#"<root xmlns:a="http://www.aiim.org/pdfa/ns/id/" a:part="2" "#;
        let attrs = |count| (0..count).map(|i| format!("x{i}=\"v=1\" ")).collect::<String>();
        let at_limit = format!("{prefix}{}/>", attrs(126));
        assert_eq!(identifier(&at_limit, PDFA_ID, "part").as_deref(), Some("2"));
        let over_limit = format!("{prefix}{}/>", attrs(127));
        assert_eq!(identifier(&over_limit, PDFA_ID, "part"), None);
        let namespaces = (0..129).map(|i| format!("xmlns:n{i}=\"urn:{i}\" ")).collect::<String>();
        assert_eq!(identifier(&format!("<root {namespaces}/>"), PDFA_ID, "part"), None);
        let many_elements = format!("<root>{}</root>", r#"<n a="v"/>"#.repeat(4097));
        assert!(!xml_limits_ok(&many_elements));
        // Not well-formed (the prefix is never declared): read by the conventional prefix, as before.
        let undeclared = r#"<rdf:Description pdfaid:part="3" pdfaid:conformance="u"/>"#;
        assert_eq!(identifier(undeclared, PDFA_ID, "part").as_deref(), Some("3"));
        assert_eq!(identifier(undeclared, PDFA_ID, "conformance").as_deref(), Some("u"));
        let over_bytes = format!("<root>{}</root>", " ".repeat(8 * 1024 * 1024));
        assert_eq!(identifier(&over_bytes, PDFA_ID, "part"), None);
    }
}
