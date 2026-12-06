//! The form's own XMP metadata: the `xmpmeta` packet of the XDP (XFA 3.3, "XDP Packets"), which
//! repeats the document's title, author and so on for tools that read the XDP without the PDF
//! around it. [`edit_xmp_packet`] lets the code that changes the document's metadata change this
//! copy too, so the two don't disagree (#8328).

use std::ops::Range;

use pdfcraft_cos::{Document, ObjRef, Object, Stream};

use crate::packets::{MAX_XDP, MAX_XDP_NODES, decode, encode};

/// The namespace of the `xmpmeta` element (XMP Specification Part 1, §7.3.2).
const XMP_META_NS: &str = "adobe:ns:meta/";

/// Whether `doc` holds a signature: an approval or certification signature, a document timestamp
/// and usage rights all are dictionaries with a `/ByteRange`.
fn holds_signature(doc: &Document) -> bool {
    doc.scan_objects().any(|(_, o)| o.as_dict().is_some_and(|d| d.contains(b"ByteRange")))
}

/// Where the form keeps its XMP packet: the stream, and whether that stream is the whole XDP (the
/// packet is the `xmpmeta` child of its root) rather than the `xmpmeta` item of an `/XFA` array.
/// The array is read in (name, stream) pairs, as the datasets writer reads it.
fn packet_stream(doc: &Document) -> Option<(ObjRef, bool)> {
    let root = doc.root()?;
    let catalog = doc.get(root);
    let acro = doc.resolve(catalog.as_dict()?.get(b"AcroForm")?);
    let xfa = acro.as_dict()?.get(b"XFA")?.clone();
    match &*doc.resolve(&xfa) {
        Object::Array(items) => {
            let at = (0..items.len()).step_by(2).find(|&i| items.get(i).and_then(Object::as_string).is_some_and(|s| s.to_text() == "xmpmeta"))?;
            Some((items.get(at + 1)?.as_ref()?, false))
        }
        Object::Stream(_) => Some((xfa.as_ref()?, true)),
        _ => None,
    }
}

/// Where the `xmpmeta` element is in `text`: the root of a packet of its own, or the first
/// `xmpmeta` child of the `xdp` root of a whole XDP (one deeper down, in the data or the template,
/// is not the form's metadata). `None` when `text` isn't well-formed XML within the template
/// parser's limits, or has no such element.
fn xmpmeta_range(text: &str, whole_xdp: bool) -> Option<Range<usize>> {
    // Most whole XDPs have no metadata packet: those aren't parsed (up to 64 MB) for each key set.
    if !text.contains("xmpmeta") || crate::xml_nesting_depth(text) > crate::MAX_XML_DEPTH {
        return None;
    }
    let opts = crate::xml::ParsingOptions { allow_dtd: false, nodes_limit: MAX_XDP_NODES };
    let xml = crate::xml::Document::parse_with_options(text, opts).ok()?;
    let root = xml.root_element();
    let is_meta = |n: &crate::xml::Node| n.is_element() && n.tag_name().name() == "xmpmeta" && n.tag_name().namespace() == Some(XMP_META_NS);
    let meta = if whole_xdp {
        if root.tag_name().name() != "xdp" {
            return None;
        }
        root.children().find(is_meta)?
    } else {
        Some(root).filter(is_meta)?
    };
    Some(meta.range())
}

/// Rewrite the form's XMP packet with `edit`, which is given the `xmpmeta` element's markup and
/// returns its replacement (`None`: no change); whether the packet changed.
///
/// The packet is the `xmpmeta` item of an `/XFA` array, or the `xmpmeta` child of the root of a
/// whole-XDP `/XFA` stream. Only that element's markup is replaced: the rest of the stream (the
/// `<?xpacket?>` wrappers around it, the other packets of a whole XDP) stays as it was, in the
/// stream's own encoding. Nothing changes when the form has no such packet, when it can't be read
/// exactly (not UTF-8 or UTF-16, decoding to more than 64 MB, not well-formed), when the edited
/// stream would no longer be well-formed, when the packet is the catalog's own metadata stream
/// (`/Root /Metadata`), which the caller edits as the document's metadata, or when the document
/// is signed: rewriting the form's stream is a change no signature allows, unlike the catalog's
/// metadata, which every signature does, so syncing the packet would invalidate them.
pub fn edit_xmp_packet(doc: &mut Document, edit: impl FnOnce(&str) -> Option<String>) -> bool {
    let Some((r, whole_xdp)) = packet_stream(doc) else { return false };
    if doc.root().and_then(|root| doc.get(root).as_dict().and_then(|c| c.reference(b"Metadata"))) == Some(r) {
        return false;
    }
    if holds_signature(doc) {
        return false;
    }
    let obj = doc.get(r);
    let Object::Stream(stream) = &*obj else { return false };
    let Ok(bytes) = stream.decoded_within(MAX_XDP) else { return false };
    let Some((text, encoding)) = decode(&bytes) else { return false };
    let Some(range) = xmpmeta_range(&text, whole_xdp) else { return false };
    let (Some(before), Some(packet), Some(after)) = (text.get(..range.start), text.get(range.clone()), text.get(range.end..)) else {
        return false;
    };
    let Some(replacement) = edit(packet).filter(|p| p != packet) else { return false };
    let updated = [before, replacement.as_str(), after].concat();
    // What the edit wrote must leave the form readable, and its metadata where it was found.
    if xmpmeta_range(&updated, whole_xdp).is_none() {
        return false;
    }
    let mut dict = stream.dict.clone();
    for key in [&b"DL"[..], b"Length"] {
        dict.remove(key);
    }
    doc.set(r, Object::Stream(Stream::flate(dict, &encode(&updated, encoding))));
    true
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use pdfcraft_cos::{Dict, Document, Object, PdfString, Stream};

    use super::*;
    use crate::packets::Encoding;

    const PACKET: &str = "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n\
<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\
<rdf:Description rdf:about=\"\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\">\
<dc:title><rdf:Alt><rdf:li xml:lang=\"x-default\">Leave request</rdf:li></rdf:Alt></dc:title>\
</rdf:Description></rdf:RDF></x:xmpmeta>\n<?xpacket end=\"w\"?>";

    /// A one-page document whose AcroForm `/XFA` entry is `xfa`, made from the streams `streams`
    /// (objects 4, 5, … in order).
    fn form(xfa: impl FnOnce(&[pdfcraft_cos::ObjRef]) -> Object, streams: &[Vec<u8>]) -> Document {
        let mut doc = Document::open(Arc::new(crate::fixtures::static_shell(""))).unwrap();
        let refs: Vec<_> = streams.iter().map(|s| doc.add(Object::Stream(Stream::flate(Dict::new(), s)))).collect();
        let xfa = xfa(&refs);
        let root = doc.root().unwrap();
        let mut catalog = doc.get(root).as_dict().unwrap().clone();
        let mut acro = doc.resolve(catalog.get(b"AcroForm").unwrap()).as_dict().unwrap().clone();
        acro.set(b"XFA".to_vec(), xfa);
        catalog.set(b"AcroForm".to_vec(), Object::Dict(acro));
        doc.set(root, Object::Dict(catalog));
        doc
    }

    fn name(s: &str) -> Object {
        Object::String(PdfString::text(s))
    }

    fn text_of(doc: &Document, r: pdfcraft_cos::ObjRef) -> (String, Encoding) {
        let Object::Stream(s) = &*doc.get(r) else { panic!("a stream") };
        decode(&s.decoded().unwrap()).unwrap()
    }

    fn retitle(packet: &str) -> Option<String> {
        Some(packet.replace(">Leave request<", ">Annual leave request<"))
    }

    #[test]
    fn the_xmpmeta_item_of_an_xfa_array_is_edited_inside_its_xpacket_wrapper() {
        let template = "<template xmlns=\"http://www.xfa.org/schema/xfa-template/3.3/\"><subform name=\"form1\"/></template>";
        let mut template_ref = None;
        let mut doc = form(
            |r| {
                template_ref = Some(r[0]);
                Object::Array(vec![name("template"), Object::Ref(r[0]), name("xmpmeta"), Object::Ref(r[1])])
            },
            &[template.as_bytes().to_vec(), PACKET.as_bytes().to_vec()],
        );
        let packet = packet_stream(&doc).unwrap().0;
        assert!(edit_xmp_packet(&mut doc, retitle));
        let (text, encoding) = text_of(&doc, packet);
        assert_eq!(text, PACKET.replace(">Leave request<", ">Annual leave request<"));
        assert_eq!(encoding, Encoding::Utf8 { bom: false });
        // The other packets are not touched; an edit that changes nothing writes nothing.
        assert_eq!(text_of(&doc, template_ref.unwrap()).0, template);
        assert!(!edit_xmp_packet(&mut doc, retitle));
    }

    #[test]
    fn only_the_xmpmeta_child_of_a_whole_xdp_is_edited_in_the_streams_encoding() {
        // An `xmpmeta` element in the data is the form's data, not its metadata.
        let decoy = "<xfa:datasets xmlns:xfa=\"http://www.xfa.org/schema/xfa-data/1.0/\"><xfa:data>\
                     <x:xmpmeta xmlns:x=\"adobe:ns:meta/\">Leave request</x:xmpmeta></xfa:data></xfa:datasets>";
        let meta = PACKET.split_once('\n').unwrap().1.rsplit_once('\n').unwrap().0;
        let xdp = format!("<xdp:xdp xmlns:xdp=\"http://ns.adobe.com/xdp/\">{decoy}{meta}</xdp:xdp>");
        let utf16 = encode(&xdp, Encoding::Utf16Le { bom: true });
        let mut doc = form(|r| Object::Ref(r[0]), &[utf16]);
        let stream = packet_stream(&doc).unwrap().0;
        assert!(edit_xmp_packet(&mut doc, |p| {
            assert!(p.starts_with("<x:xmpmeta") && p.ends_with("</x:xmpmeta>") && !p.contains("xfa:data"), "{p}");
            retitle(p)
        }));
        let (text, encoding) = text_of(&doc, stream);
        assert_eq!(encoding, Encoding::Utf16Le { bom: true });
        assert!(text.starts_with(&format!("<xdp:xdp xmlns:xdp=\"http://ns.adobe.com/xdp/\">{decoy}")), "{text}");
        assert!(text.contains(">Annual leave request<"), "{text}");
    }

    #[test]
    fn an_edit_that_would_break_the_form_or_the_catalogs_own_packet_is_left_alone() {
        let mut doc = form(|r| Object::Array(vec![name("xmpmeta"), Object::Ref(r[0])]), &[PACKET.as_bytes().to_vec()]);
        let packet = packet_stream(&doc).unwrap().0;
        assert!(!edit_xmp_packet(&mut doc, |p| Some(p.replace("</dc:title>", ""))), "not well-formed");
        assert!(!edit_xmp_packet(&mut doc, |_| Some("<other/>".into())), "no metadata left");
        assert_eq!(text_of(&doc, packet).0, PACKET);
        // The same stream as `/Root /Metadata`: the caller edits it as the document's own.
        let root = doc.root().unwrap();
        doc.update_dict(root, |c| c.set(b"Metadata".to_vec(), Object::Ref(packet))).unwrap();
        assert!(!edit_xmp_packet(&mut doc, retitle));
        assert_eq!(text_of(&doc, packet).0, PACKET);
    }
}
