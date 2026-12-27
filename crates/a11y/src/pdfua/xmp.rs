//! The text formats inside a PDF that PDF/UA looks into: the XMP metadata packet and the XFA form.

use pdfcraft_cos::{Dict, Document, Object};

use super::checks::dict_at;
use crate::content;

/// XMP packets and XFA streams larger than this are not read.
const MAX_PACKET: usize = 32 << 20;

/// The catalog's XMP metadata packet as text, when the catalog has a metadata stream.
pub(super) fn metadata(doc: &Document, cat: &Dict) -> Option<String> {
    let m = doc.resolve(cat.get(b"Metadata")?);
    let Object::Stream(s) = &*m else { return None };
    s.decoded_within(MAX_PACKET).ok().map(|b| String::from_utf8_lossy(&b).into_owned())
}

/// The value of the simple XMP property `key` (`prefix:name`), written either as an attribute or as
/// an element; for an `rdf:Alt`, `rdf:Seq` or `rdf:Bag`, its first item. Entities are unescaped.
pub(super) fn xmp_value(xmp: &str, key: &str) -> Option<String> {
    let mut from = 0;
    while let Some(at) = xmp.get(from..).and_then(|rest| rest.find(key)).map(|i| i + from) {
        from = at + key.len();
        // An attribute stands after white space; anything else is a longer name ending in `key`.
        if !xmp.get(..at).and_then(|before| before.chars().next_back()).is_some_and(char::is_whitespace) {
            continue;
        }
        // `key = "value"`, white space allowed around the equals sign.
        let Some(after) = xmp.get(from..).map(str::trim_start).and_then(|r| r.strip_prefix('=')).map(str::trim_start) else { continue };
        if let Some(quote) = after.chars().next().filter(|q| matches!(q, '"' | '\'')) {
            let rest = after.get(1..)?;
            return rest.find(quote).and_then(|end| rest.get(..end)).map(unescape);
        }
    }
    let open = format!("<{key}");
    let close = format!("</{key}>");
    let mut from = 0;
    while let Some(at) = xmp.get(from..).and_then(|rest| rest.find(&open)).map(|i| i + from) {
        let after = xmp.get(at + open.len()..)?;
        // `<dc:title>` or `<dc:title xml:lang=…>`, not `<dc:titles>`.
        if after.starts_with('>') || after.starts_with(char::is_whitespace) {
            let body = after.get(after.find('>')? + 1..)?;
            let inner = body.get(..body.find(&close)?)?;
            if let Some(li) = inner.find("<rdf:li") {
                let item = inner.get(li..)?;
                let start = item.find('>')? + 1;
                let text = item.get(start..)?;
                return Some(unescape(text.get(..text.find("</rdf:li>")?)?.trim()));
            }
            return Some(unescape(inner.trim()));
        }
        from = at + open.len();
    }
    None
}

fn unescape(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&")
}

/// The PDF/UA identification namespace, and Dublin Core's.
pub(super) const NS_PDFUA: &str = "http://www.aiim.org/pdfua/ns/id/";
pub(super) const NS_DC: &str = "http://purl.org/dc/elements/1.1/";

/// Namespace declarations read from one packet at most.
const MAX_DECLARATIONS: usize = 256;

/// The prefixes the packet binds to namespace `uri` (`xmlns:prefix="uri"`).
fn prefixes(xmp: &str, uri: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut rest = xmp;
    for _ in 0..MAX_DECLARATIONS {
        let Some(at) = rest.find("xmlns:") else { break };
        rest = rest.get(at + "xmlns:".len()..).unwrap_or("");
        let end = rest.find(|c: char| c.is_whitespace() || c == '=').unwrap_or(rest.len());
        let (prefix, after) = rest.split_at(end);
        let value = after.trim_start().strip_prefix('=').map(str::trim_start).and_then(|v| {
            let quote = v.chars().next().filter(|q| matches!(q, '"' | '\''))?;
            let v = v.get(1..)?;
            v.get(..v.find(quote)?)
        });
        if value == Some(uri) && !prefix.is_empty() {
            found.push(prefix.to_owned());
        }
    }
    found
}

/// The simple property `local` of namespace `uri`, under whatever prefix the packet binds to it;
/// `fallback` is the customary prefix, tried when the packet declares none.
pub(super) fn xmp_property(xmp: &str, uri: &str, fallback: &str, local: &str) -> Option<String> {
    let mut names = prefixes(xmp, uri);
    if names.is_empty() {
        names.push(fallback.to_owned());
    }
    names.iter().find_map(|p| xmp_value(xmp, &format!("{p}:{local}")))
}

/// The PDF/UA part the packet declares (`pdfuaid:part`).
pub(super) fn declared_in(xmp: &str) -> Option<u8> {
    xmp_property(xmp, NS_PDFUA, "pdfuaid", "part").and_then(|p| p.trim().parse().ok())
}

/// Whether the packet names a language anywhere: an `xml:lang` that is a language tag, and not
/// `x-default`.
pub(super) fn xmp_has_language(xmp: &str) -> bool {
    let mut rest = xmp;
    while let Some(at) = rest.find("xml:lang") {
        rest = rest.get(at + "xml:lang".len()..).unwrap_or("");
        let Some(after) = rest.trim_start().strip_prefix('=').map(str::trim_start) else { continue };
        let Some(quote) = after.chars().next().filter(|q| matches!(q, '"' | '\'')) else { continue };
        let value = after.get(1..).unwrap_or("");
        let lang = value.get(..value.find(quote).unwrap_or(0)).unwrap_or("").trim();
        if !lang.eq_ignore_ascii_case("x-default") && content::is_language_tag(lang) {
            return true;
        }
    }
    false
}

/// Whether the form's XFA asks for dynamic rendering: `dynamicRender` is `required` in the
/// `config` packet (config/acrobat/acrobat7). `None` when a packet could not be read, so the
/// answer is not known.
pub(super) fn xfa_requires_dynamic_render(doc: &Document, cat: &Dict) -> Option<bool> {
    let Some(xfa) = dict_at(doc, cat, b"AcroForm").and_then(|f| f.get(b"XFA").map(|x| doc.resolve(x))) else { return Some(false) };
    let read = |part: &Object| -> Option<Option<bool>> {
        let Object::Stream(s) = part else { return None };
        Some(s.decoded_within(MAX_PACKET).ok().map(|b| config_requires_dynamic_render(&String::from_utf8_lossy(&b))))
    };
    match &*xfa {
        Object::Array(items) => {
            // Packets come as name, stream pairs; only the config packet matters.
            for pair in items.chunks(2) {
                let [name, stream] = pair else { continue };
                if doc.resolve(name).as_string().is_some_and(|n| n.to_text() == "config")
                    && let Some(answer) = read(&doc.resolve(stream))
                {
                    return answer;
                }
            }
            Some(false)
        }
        // A whole XDP document in one stream.
        whole => read(whole).unwrap_or(Some(false)),
    }
}

/// Whether the XML's `config` element has `acrobat/acrobat7/dynamicRender` set to `required`.
/// Comments, and anything outside that path, are ignored.
pub(super) fn config_requires_dynamic_render(xml: &str) -> bool {
    let mut bare = String::with_capacity(xml.len());
    let mut rest = xml;
    while let Some(at) = rest.find("<!--") {
        bare.push_str(rest.get(..at).unwrap_or(""));
        match rest.get(at..).and_then(|r| r.find("-->")) {
            Some(end) => rest = rest.get(at + end + 3..).unwrap_or(""),
            None => {
                rest = "";
                break;
            }
        }
    }
    bare.push_str(rest);
    ["config", "acrobat", "acrobat7"].iter().try_fold(bare.as_str(), |inner, tag| element(inner, tag)).is_some_and(dynamic_render_required)
}

/// What stands between the first `<tag …>` and its `</tag>`; none for a closed element.
fn element<'a>(xml: &'a str, tag: &str) -> Option<&'a str> {
    let open = format!("<{tag}");
    let mut from = 0;
    while let Some(at) = xml.get(from..).and_then(|r| r.find(&open)).map(|i| i + from) {
        let after = xml.get(at + open.len()..)?;
        from = at + open.len();
        if after.starts_with('>') || after.starts_with(char::is_whitespace) {
            let head = after.get(..after.find('>')?)?;
            if head.ends_with('/') {
                return None;
            }
            let body = after.get(head.len() + 1..)?;
            return body.get(..body.find(&format!("</{tag}>"))?);
        }
    }
    None
}

pub(super) fn dynamic_render_required(xml: &str) -> bool {
    let tag = "<dynamicRender";
    let mut rest = xml;
    while let Some(at) = rest.find(tag) {
        let Some(after) = rest.get(at + tag.len()..) else { return false };
        if after.starts_with('>') || after.starts_with(char::is_whitespace) {
            let Some(body) = after.find('>').and_then(|close| after.get(close + 1..)) else { return false };
            if body.split('<').next().is_some_and(|value| value.trim() == "required") {
                return true;
            }
            // Resume after this tag's `>`, so each byte is scanned once however many openings repeat.
            rest = body;
            continue;
        }
        rest = after;
    }
    false
}
