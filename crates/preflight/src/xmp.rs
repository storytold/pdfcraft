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

/// A PDF date (`D:YYYYMMDDHHmmSSOHH'mm'`) as an XMP (ISO 8601) date.
pub fn iso_date(pdf: &str) -> Option<String> {
    let d = pdf.trim().trim_start_matches("D:");
    let digits: String = d.chars().take_while(char::is_ascii_digit).collect();
    if digits.len() < 4 {
        return None;
    }
    let part = |a: usize, b: usize, def: &str| digits.get(a..b).unwrap_or(def).to_string();
    let (y, mo, da, h, mi, s) = (part(0, 4, "0000"), part(4, 6, "01"), part(6, 8, "01"), part(8, 10, "00"), part(10, 12, "00"), part(12, 14, "00"));
    let rest = &d[digits.len()..];
    let tz = match rest.chars().next() {
        Some('Z') | None => "Z".to_string(),
        Some(sign @ ('+' | '-')) => {
            let t: String = rest[1..].chars().filter(char::is_ascii_digit).collect();
            format!("{sign}{}:{}", t.get(0..2).unwrap_or("00"), t.get(2..4).unwrap_or("00"))
        }
        _ => "Z".to_string(),
    };
    Some(format!("{y}-{mo}-{da}T{h}:{mi}:{s}{tz}"))
}

/// Whether a document information entry says nothing, as Document Properties has it.
pub(crate) fn blank(value: &str) -> bool {
    value.chars().all(|c| c == '\0' || c.is_whitespace())
}

fn info(doc: &Document, key: &str) -> Option<String> {
    let i = doc.trailer().get(b"Info").map(|i| doc.resolve(i))?;
    i.as_dict()?.get(key.as_bytes()).and_then(|v| doc.resolve(v).as_string().map(|s| s.to_text())).filter(|s| !blank(s))
}

/// Namespace URIs of RDF and of the schemas that mirror the document information.
const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
const DC: &str = "http://purl.org/dc/elements/1.1/";
const PDF: &str = "http://ns.adobe.com/pdf/1.3/";
const XMP: &str = "http://ns.adobe.com/xap/1.0/";

/// The element that holds the value of a property or array item: its `rdf:value` when it has
/// qualifiers (ISO 16684-1 7.9.2.5), which may stand in an `rdf:Description`.
fn value_of<'a>(el: &'a craft_xml::El, scope: &NsScope<'a>) -> (&'a craft_xml::El, NsScope<'a>) {
    let child =
        |el: &'a craft_xml::El, scope: &NsScope<'a>, local| el.elements().map(|c| (c, scope.child(c))).find(|(c, scope)| scope.is(c, RDF, local));
    let (node, scope) = child(el, scope, "Description").unwrap_or_else(|| (el, scope.clone()));
    child(node, &scope, "value").unwrap_or((node, scope))
}

/// The text of a property or array item. `rdf:value` may be an attribute too, and a URI may be
/// given as `rdf:resource`.
fn text_of<'a>(el: &'a craft_xml::El, scope: &NsScope<'a>) -> String {
    let (node, scope) = value_of(el, scope);
    let attr = scope.attr(node, RDF, "value").or_else(|| scope.attr(node, RDF, "resource"));
    attr.map_or_else(|| node.text(), Into::into).trim().to_owned()
}

/// The values the document's own packet gives a property, by its expanded name: each item of an
/// array, and of a language alternative the default one. Only the document's properties are read,
/// not those of a structure in them (a file it was made from has a title too).
fn stated(root: &craft_xml::El, ns: &str, local: &str) -> Vec<String> {
    let top = NsScope::root().child(root);
    let rdf = if top.is(root, RDF, "RDF") {
        Some((root, top))
    } else {
        root.elements().map(|el| (el, top.child(el))).find(|(el, scope)| scope.is(el, RDF, "RDF"))
    };
    let Some((rdf, scope)) = rdf else { return Vec::new() };
    for description in rdf.elements() {
        let scope = scope.child(description);
        if let Some(v) = scope.attr(description, ns, local) {
            return vec![v.trim().to_owned()];
        }
        let Some(property) = description.elements().find(|p| scope.child(p).is(p, ns, local)) else { continue };
        let outer = scope.child(property);
        let (holder, scope) = value_of(property, &outer);
        let array = holder.elements().find(|a| {
            let scope = scope.child(a);
            ["Alt", "Seq", "Bag"].iter().any(|kind| scope.is(a, RDF, kind))
        });
        let Some(array) = array else {
            return vec![text_of(property, &outer)];
        };
        let scope = scope.child(array);
        let item = |li| text_of(li, &scope.child(li));
        let mut items = array.elements().filter(|li| scope.child(li).is(li, RDF, "li"));
        if array.local() != "Alt" {
            return items.map(item).collect();
        }
        let first = items.next();
        let default = first.into_iter().chain(items).find(|li| li.attr("xml:lang") == Some("x-default"));
        return default.or(first).map(item).into_iter().collect();
    }
    Vec::new()
}

/// Whether the day of an XMP date that names one (`YYYY-MM-DD`, with or without a time) is in its
/// month, leap years included. `YYYY` and `YYYY-MM` have no day to check.
fn real_day(date: &str) -> bool {
    let mut parts = date.split('T').next().unwrap_or_default().split('-');
    let (Some(year), Some(month), Some(day)) = (parts.next(), parts.next(), parts.next()) else { return true };
    let (Ok(year), Ok(month), Ok(day)) = (year.parse::<u32>(), month.parse::<u32>(), day.parse::<u32>()) else { return false };
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    (1..=days).contains(&day)
}

/// The XMP packet for `doc` declaring `level`, from its document information. What only the packet
/// `doc` has states (PDF 2.0 files keep their title there) is carried over, so it isn't lost.
pub fn packet(doc: &Document, level: crate::Level) -> String {
    let earlier = crate::metadata_bytes(doc).and_then(|b| parse(&crate::xmp_types::unicode(&b)));
    let said = |ns, local| earlier.as_ref().map(|root| stated(root, ns, local)).unwrap_or_default();
    let texts = |key, ns, local| match info(doc, key) {
        Some(v) => vec![esc(&v)],
        None => said(ns, local).iter().filter(|v| !v.is_empty()).map(|v| esc(v)).collect(),
    };
    let date = |key, local| {
        let own = info(doc, key).and_then(|d| iso_date(&d));
        own.or_else(|| said(XMP, local).into_iter().find(|d| crate::xmp_types::date(d) && real_day(d)))
    };
    let mut props = String::new();
    for t in texts("Title", DC, "title") {
        props.push_str(&format!("   <dc:title><rdf:Alt><rdf:li xml:lang=\"x-default\">{t}</rdf:li></rdf:Alt></dc:title>\n"));
    }
    let authors: String = texts("Author", DC, "creator").iter().map(|a| format!("<rdf:li>{a}</rdf:li>")).collect();
    if !authors.is_empty() {
        props.push_str(&format!("   <dc:creator><rdf:Seq>{authors}</rdf:Seq></dc:creator>\n"));
    }
    for s in texts("Subject", DC, "description") {
        props.push_str(&format!("   <dc:description><rdf:Alt><rdf:li xml:lang=\"x-default\">{s}</rdf:li></rdf:Alt></dc:description>\n"));
    }
    for (key, ns, local, name) in [
        ("Keywords", PDF, "Keywords", "pdf:Keywords"),
        ("Producer", PDF, "Producer", "pdf:Producer"),
        ("Creator", XMP, "CreatorTool", "xmp:CreatorTool"),
    ] {
        for v in texts(key, ns, local) {
            props.push_str(&format!("   <{name}>{v}</{name}>\n"));
        }
    }
    for (key, local) in [("CreationDate", "CreateDate"), ("ModDate", "ModifyDate")] {
        if let Some(d) = date(key, local) {
            props.push_str(&format!("   <xmp:{local}>{d}</xmp:{local}>\n"));
        }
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
