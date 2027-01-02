//! The XML inside a PDF that PDF/UA looks into: the XMP metadata packet and the XFA form.

use std::collections::HashSet;

use craft_xml::{Canonical, Doctype, El, Limits, Local, Options};
use pdfcraft_cos::{Dict, Document, Object};

use crate::content;

/// XMP packets and XFA streams larger than this are not read.
const MAX_PACKET: usize = 32 << 20;

/// The namespaces of the properties read, and of the RDF around them, by the names used here.
const XMP_NAMES: Canonical<'static> = Canonical::new(&[
    ("pdfuaid", "http://www.aiim.org/pdfua/ns/id/"),
    ("dc", "http://purl.org/dc/elements/1.1/"),
    ("rdf", "http://www.w3.org/1999/02/22-rdf-syntax-ns#"),
]);

/// `xml` as a tree, in UTF-8 or UTF-16; `None` when it isn't well-formed or is over a limit.
fn parse(xml: &[u8], names: Options) -> Option<El> {
    let limits = Limits { max_input: MAX_PACKET, max_depth: 256, max_nodes: 1_000_000, max_attrs_total: 1_000_000, ..Limits::DEFAULT };
    Options { doctype: Doctype::Reject, ..names }.strict().with_limits(limits).parse(xml).ok()
}

/// The catalog's XMP metadata.
pub(super) enum Metadata {
    /// The catalog has no metadata stream.
    Missing,
    /// There is a stream, but it can't be decoded within the limits or isn't well-formed XML, so
    /// what it says is not known.
    Unreadable,
    Packet(Packet),
}

impl Metadata {
    pub(super) fn read(doc: &Document, cat: &Dict) -> Metadata {
        let Some(m) = cat.get(b"Metadata").map(|m| doc.resolve(m)) else { return Metadata::Missing };
        let Object::Stream(s) = &*m else { return Metadata::Missing };
        s.decoded_within(MAX_PACKET).ok().and_then(|b| Packet::parse(&b)).map_or(Metadata::Unreadable, Metadata::Packet)
    }

    /// The PDF/UA part the metadata declares.
    pub(super) fn declared(&self) -> Option<u8> {
        match self {
            Metadata::Packet(p) => p.declared(),
            Metadata::Missing | Metadata::Unreadable => None,
        }
    }
}

/// A parsed XMP packet. Names are matched by namespace, so any prefix does; a prefix the packet
/// doesn't declare where it is used stands for no namespace.
pub(super) struct Packet(El);

impl Packet {
    pub(super) fn parse(xmp: &[u8]) -> Option<Packet> {
        parse(xmp, Options::canonical(&XMP_NAMES)).map(Packet)
    }

    fn elements(&self) -> impl Iterator<Item = &El> {
        std::iter::once(&self.0).chain(self.0.descendants())
    }

    /// The property `name` (`dc:title`, by the prefixes of [`XMP_NAMES`]) of the document, written
    /// as an attribute or an element of an `rdf:Description`; of several values (languages, list
    /// items) the first that isn't blank. `None` when there is none.
    pub(super) fn property(&self, name: &str) -> Option<String> {
        let filled = |s: &str| Some(s.trim().to_owned()).filter(|s| !s.is_empty());
        let in_element = |p: &El| {
            let items = p.descendants().filter(|d| matches!(d.name.as_str(), "rdf:li" | "rdf:value"));
            std::iter::once(p).chain(items).find_map(|e| filled(&e.text()))
        };
        self.elements()
            .filter(|e| e.name == "rdf:RDF")
            .flat_map(|rdf| rdf.children("rdf:Description"))
            .find_map(|d| d.attr(name).and_then(filled).or_else(|| d.children(name).find_map(in_element)))
    }

    /// The PDF/UA part the packet declares (`pdfuaid:part`).
    pub(super) fn declared(&self) -> Option<u8> {
        self.property("pdfuaid:part").and_then(|p| p.parse().ok())
    }

    /// Whether the packet names a language anywhere: an `xml:lang` that is a language tag, and not
    /// `x-default`.
    pub(super) fn has_language(&self) -> bool {
        self.elements().filter_map(|e| e.attr("xml:lang")).map(str::trim).any(|l| !l.eq_ignore_ascii_case("x-default") && content::is_language_tag(l))
    }
}

/// Whether the form's XFA asks for dynamic rendering: `dynamicRender` is `required` in the
/// `config` packet (config/acrobat/acrobat7). `None` when the XFA could not be read, so the answer
/// is not known.
pub(super) fn xfa_requires_dynamic_render(doc: &Document, cat: &Dict) -> Option<bool> {
    let form = doc.resolve(cat.get(b"AcroForm").unwrap_or(&Object::Null));
    let xfa = match &*form {
        Object::Null => return Some(false),
        form => doc.resolve(form.as_dict()?.get(b"XFA").unwrap_or(&Object::Null)),
    };
    // All the packets read share one budget, and each is read once however often it is named.
    let mut budget = MAX_PACKET;
    let mut read = |part: &Object| -> Option<bool> {
        let Object::Stream(s) = part else { return None };
        let Ok(xml) = s.decoded_within(budget) else {
            // How much was decoded isn't known: nothing more is.
            budget = 0;
            return None;
        };
        budget = budget.saturating_sub(xml.len());
        config_requires_dynamic_render(&xml)
    };
    match &*xfa {
        Object::Null => Some(false),
        // Packets come as name, stream pairs; only the config packet matters.
        Object::Array(items) => {
            let mut answer = Some(false);
            let mut seen = HashSet::new();
            for pair in items.chunks(2) {
                let [name, stream] = pair else { return None };
                if doc.resolve(name).as_string()?.to_text() != "config" {
                    continue;
                }
                if stream.as_ref().is_some_and(|r| !seen.insert(r)) {
                    continue;
                }
                match read(&doc.resolve(stream)) {
                    Some(false) => {}
                    Some(true) => return Some(true),
                    None => answer = None,
                }
            }
            answer
        }
        // A whole XDP document in one stream.
        whole => read(whole),
    }
}

/// Whether an XFA document, or its `config` packet alone, has `config/acrobat/acrobat7/dynamicRender`
/// set to `required`, under any namespace prefix. `None` when it is neither, or can't be parsed.
pub(super) fn config_requires_dynamic_render(xml: &[u8]) -> Option<bool> {
    let root = parse(xml, Options::local())?;
    let configs: Vec<&El> = match root.local() {
        "config" => vec![&root],
        "xdp" => root.children(Local("config")).collect(),
        _ => return None,
    };
    let mut settings = configs
        .into_iter()
        .flat_map(|c| c.children(Local("acrobat")))
        .flat_map(|a| a.children(Local("acrobat7")))
        .flat_map(|a| a.children(Local("dynamicRender")));
    Some(settings.any(|d| d.text().trim() == "required"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const RDF: &str = "xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"";
    const DC: &str = "xmlns:dc=\"http://purl.org/dc/elements/1.1/\"";
    const UA: &str = "http://www.aiim.org/pdfua/ns/id/";

    /// A packet whose one description has `attrs` and holds `kids`.
    fn packet(attrs: &str, kids: &str) -> Packet {
        let xml =
            format!("<?xpacket begin=\"\"?><rdf:RDF {RDF} {DC}><rdf:Description {attrs}>{kids}</rdf:Description></rdf:RDF><?xpacket end=\"w\"?>  ");
        Packet::parse(xml.as_bytes()).expect("well-formed")
    }

    fn utf16(xml: &str) -> Vec<u8> {
        [0xFF, 0xFE].into_iter().chain(xml.encode_utf16().flat_map(u16::to_le_bytes)).collect()
    }

    #[test]
    fn xmp_properties_are_read_in_either_form() {
        let x = packet(
            &format!("xmlns:pdfuaid=\"{UA}\" pdfuaid:part = '1' dc:x='a &amp; b'"),
            "<dc:title xml:lang=\"en\"><rdf:Alt><rdf:li xml:lang=\"x-default\"> </rdf:li><rdf:li xml:lang=\"es\">Árbol &lt;1&gt;</rdf:li></rdf:Alt></dc:title>\
             <pdfuaid:rev>2024</pdfuaid:rev><dc:titles>no</dc:titles>",
        );
        assert_eq!(x.declared(), Some(1));
        assert_eq!(x.property("dc:x").as_deref(), Some("a & b"));
        assert_eq!(x.property("pdfuaid:rev").as_deref(), Some("2024"));
        assert_eq!(x.property("dc:title").as_deref(), Some("Árbol <1>"), "the first item that isn't blank");
        assert_eq!(x.property("dc:description"), None);
        assert_eq!(packet("", "<dc:title><!-- Draft --></dc:title>").property("dc:title"), None, "a comment is no title");
        for broken in ["", "pdfuaid:part=\"1", "<dc:title>", "<rdf:RDF><rdf:li>é", "<a b='", "<a></b>"] {
            assert!(Packet::parse(broken.as_bytes()).is_none(), "{broken}");
        }
    }

    #[test]
    fn xmp_names_go_by_the_namespace_in_scope() {
        assert_eq!(packet(&format!("xmlns:ua=\"{UA}\" ua:part=\"2\""), "").declared(), Some(2));
        assert_eq!(packet(&format!("xmlns:ua=\"{UA}\""), "<ua:part>2</ua:part>").declared(), Some(2));
        assert_eq!(packet("", &format!("<part xmlns=\"{UA}\">2</part>")).declared(), Some(2), "the default namespace");
        // The customary prefix bound to another namespace, or to none, isn't PDF/UA's.
        assert_eq!(packet("xmlns:pdfuaid=\"urn:x\" pdfuaid:part=\"1\"", "").declared(), None);
        assert_eq!(packet("pdfuaid:part=\"1\"", "").declared(), None);
        // A prefix rebound on an element inside means the inner namespace there.
        let rebound = packet(&format!("xmlns:ua=\"{UA}\""), "<ua:part xmlns:ua=\"urn:x\">1</ua:part>");
        assert_eq!(rebound.declared(), None);
        // The RDF around a title may use any prefix too.
        let other = "<r:RDF xmlns:r=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\" xmlns:d=\"http://purl.org/dc/elements/1.1/\">\
                     <r:Description><d:title><r:Alt><r:li>Report</r:li></r:Alt></d:title></r:Description></r:RDF>";
        assert_eq!(Packet::parse(other.as_bytes()).and_then(|p| p.property("dc:title")).as_deref(), Some("Report"));
        let foreign = "<d:title><q:li xmlns:q=\"urn:x\">Report</q:li></d:title>".replace("d:", "dc:");
        assert_eq!(packet("", &foreign).property("dc:title"), None, "an item of another namespace");
    }

    #[test]
    fn a_metadata_language_must_be_a_language_tag() {
        let title = |lang: &str| packet("", &format!("<dc:title><rdf:Alt><rdf:li xml:lang{lang}>a</rdf:li></rdf:Alt></dc:title>"));
        assert!(title("=\"en-CA\"").has_language());
        assert!(title(" = 'fr'").has_language());
        assert!(!title("=\"x-default\"").has_language());
        assert!(!title("=\"not a tag!\"").has_language());
    }

    #[test]
    fn dynamic_render_counts_only_in_the_acrobat7_config() {
        let on = "<dynamicRender>required</dynamicRender>";
        let seven =
            |inner: &str| config_requires_dynamic_render(format!("<config><acrobat><acrobat7>{inner}</acrobat7></acrobat></config>").as_bytes());
        assert_eq!(seven(on), Some(true));
        assert_eq!(seven("<dynamicRender xmlns=\"x\"> required\n</dynamicRender>"), Some(true));
        assert_eq!(seven("<dynamicRender>forbidden</dynamicRender>"), Some(false));
        assert_eq!(seven("<dynamicRenderX>required</dynamicRenderX>"), Some(false));
        assert_eq!(seven("<dynamicRender/>required"), Some(false), "a closed element has no value");
        assert_eq!(seven(&format!("<!-- {on} -->")), Some(false));
        let whole = |xml: &str| config_requires_dynamic_render(xml.as_bytes());
        assert_eq!(whole(&format!("<config><present>{on}</present></config>")), Some(false));
        assert_eq!(whole(&format!("<xdp><datasets>{on}</datasets></xdp>")), Some(false));
        // What can't be read, or is no XFA configuration, leaves the answer open.
        for unknown in ["", "<config>", "<config/", "<datasets/>", "<config>&nope;</config>"] {
            assert_eq!(whole(unknown), None, "{unknown}");
        }
    }

    #[test]
    fn xfa_config_elements_may_have_a_prefix() {
        let config = |p: &str, value: &str| {
            format!(
                "<{p}config xmlns:{ns}=\"http://www.xfa.org/schema/xci/2.6/\"><{p}acrobat><{p}acrobat7><{p}dynamicRender>{value}</{p}dynamicRender>\
                 </{p}acrobat7></{p}acrobat></{p}config>",
                ns = "xci"
            )
        };
        let whole = |xml: &str| format!("<xdp:xdp xmlns:xdp=\"http://ns.adobe.com/xdp/\">{xml}</xdp:xdp>");
        for prefix in ["", "xci:"] {
            for (value, want) in [("required", true), ("forbidden", false)] {
                let xml = config(prefix, value);
                assert_eq!(config_requires_dynamic_render(xml.as_bytes()), Some(want), "{xml}");
                assert_eq!(config_requires_dynamic_render(whole(&xml).as_bytes()), Some(want), "{xml}");
            }
        }
    }

    #[test]
    fn xml_in_utf_16_is_read() {
        let config = |value: &str| utf16(&format!("<config><acrobat><acrobat7><dynamicRender>{value}</dynamicRender></acrobat7></acrobat></config>"));
        assert_eq!(config_requires_dynamic_render(&config("required")), Some(true));
        assert_eq!(config_requires_dynamic_render(&config("forbidden")), Some(false));
        let xmp = format!("<rdf:RDF {RDF}><rdf:Description xmlns:pdfuaid=\"{UA}\" pdfuaid:part=\"1\"/></rdf:RDF>");
        assert_eq!(Packet::parse(&utf16(&xmp)).and_then(|p| p.declared()), Some(1));
    }

    #[test]
    fn hostile_xml_is_refused_in_one_pass() {
        let start = std::time::Instant::now();
        assert_eq!(config_requires_dynamic_render("<config ".repeat(100_000).as_bytes()), None);
        assert_eq!(config_requires_dynamic_render("<config>".repeat(100_000).as_bytes()), None);
        assert_eq!(config_requires_dynamic_render(b"<!DOCTYPE config [<!ENTITY a 'required'>]><config>&a;</config>"), None);
        assert!(start.elapsed() < std::time::Duration::from_secs(3), "{:?}", start.elapsed());
    }
}
