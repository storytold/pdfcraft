//! Keep unrelated RDF properties, even when the input uses different namespace prefixes.
//! Update only the file identity, print properties and modification date on the copy.

use craft_xml::{El, Node};
use pdfcraft_cos::{Dict, Document, Object, PdfString, Stream, pdf_date};

use super::{Level, info, xmp};

const PDF: &str = "http://ns.adobe.com/pdf/1.3/";
const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";

fn replaced(ns: Option<&str>, local: &str) -> bool {
    matches!(
        (ns, local),
        (Some(xmp::PDFX_ID | "http://ns.adobe.com/pdfx/1.3/"), "GTS_PDFXVersion" | "GTS_PDFXConformance")
            | (Some(xmp::XMP_BASIC), "ModifyDate" | "MetadataDate")
            | (Some(xmp::XMP_MM), "VersionID" | "InstanceID" | "RenditionClass")
            | (Some(PDF), "Trapped" | "PDFVersion")
    )
}

// A namespace scope only borrows the element's attributes. Keep a shallow copy
// while mutating the children, even when the metadata contains a deep RDF tree.
fn header(el: &El) -> El {
    El { name: el.name.clone(), attrs: el.attrs.clone(), children: Vec::new() }
}

// Keep the position of rdf:RDF so the cleaned tree can be read with its original
// namespace bindings, including declarations above the RDF node.
fn clear_print_fields(tree: &mut El) -> Result<Option<usize>, String> {
    let gone = |ns: Option<&str>, local: &str, text: &str| {
        replaced(ns, local)
            || text.trim().is_empty()
                && matches!((ns, local), (Some(xmp::DC), "title") | (Some(xmp::XMP_BASIC), "CreateDate") | (Some(xmp::XMP_MM), "DocumentID"))
    };
    let root = xmp::NsScope::root();
    let before = header(tree);
    let rdf_header;
    let scope = root.child(&before);
    let (rdf, scope, position) = if scope.is(&before, RDF, "RDF") {
        (tree, scope, None)
    } else {
        let index = {
            let mut matches = tree.elements().enumerate().filter(|(_, el)| scope.child(el).is(el, RDF, "RDF"));
            let (index, el) = matches.next().ok_or("No RDF in the existing XMP metadata")?;
            if matches.next().is_some() {
                return Err("Cannot safely edit multiple RDF packets".into());
            }
            rdf_header = header(el);
            index
        };
        (tree.elements_mut().nth(index).ok_or("Missing RDF")?, scope.child(&rdf_header), Some(index))
    };
    // A description this leaves without a property goes, or each export of a copy would add one.
    let mut emptied = Vec::new();
    for desc in rdf.elements_mut() {
        let original = header(desc);
        let ns = scope.child(&original);
        if !ns.is(&original, RDF, "Description") || ns.attr(&original, RDF, "about").is_some_and(|s| !s.is_empty()) {
            emptied.push(false);
            continue;
        }
        let held = (desc.attrs.len(), desc.children.len());
        desc.attrs.retain(|(key, value)| !gone(ns.attr_ns(key), key.rsplit(':').next().unwrap_or(key), value));
        desc.children.retain(|node| match node {
            Node::El(el) => !gone(ns.child(el).el_ns(el), el.local(), &el.deep_text()),
            _ => true,
        });
        let property = |key: &str| key != "xmlns" && !key.starts_with("xmlns:") && !(ns.attr_ns(key) == Some(RDF) && key.ends_with(":about"));
        emptied.push(
            held != (desc.attrs.len(), desc.children.len())
                && !desc.attrs.iter().any(|(key, _)| property(key))
                && !desc.children.iter().any(|node| matches!(node, Node::El(_))),
        );
    }
    let mut emptied = emptied.into_iter();
    rdf.children.retain(|node| !(matches!(node, Node::El(_)) && emptied.next().unwrap_or(false)));
    Ok(position)
}

fn instance_id(doc: &Document, now: i64) -> Result<String, String> {
    let id = pdfcraft_cos::new_file_id(doc.bytes(), now as u64);
    let raw = id.as_array().and_then(|a| a.first()).and_then(Object::as_string).ok_or("Missing file ID")?;
    let hex: String = raw.bytes.iter().map(|b| format!("{b:02x}")).collect();
    if hex.len() != 32 {
        return Err("Invalid file ID".into());
    }
    Ok(format!("uuid:{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..]))
}

pub(super) fn install(doc: &mut Document, cat: &mut Dict, fallback: &str, now: i64) -> Result<(), String> {
    let existing = match cat.get(b"Metadata") {
        None => String::new(),
        Some(m) => match &*doc.resolve(m) {
            Object::Null => String::new(),
            Object::Stream(stream) => {
                let bytes = stream.decoded_within(xmp::MAX_XMP_BYTES).map_err(|e| e.to_string())?;
                String::from_utf8(bytes).map_err(|_| "Cannot safely edit non-UTF-8 XMP metadata")?
            }
            _ => return Err("Malformed XMP metadata".into()),
        },
    };
    let mut tree = if existing.is_empty() {
        El::new("x:xmpmeta").with_attr("xmlns:x", "adobe:ns:meta/").with_child(El::new("rdf:RDF").with_attr("xmlns:rdf", RDF))
    } else {
        xmp::parse(&existing).ok_or("Cannot safely update the existing XMP metadata")?
    };
    let meta_trap = xmp::property(&existing, PDF, "Trapped", &[]).filter(|s| !s.trim().is_empty());
    let index = clear_print_fields(&mut tree)?;
    // If a blank property preceded a valid one, keep the latter instead of appending a duplicate.
    let cleaned = tree.to_xml();
    let prop = |ns, key| xmp::property(&cleaned, ns, key, &[]).filter(|s| !s.trim().is_empty());
    let mut fields = match doc.trailer().get(b"Info") {
        None => Dict::new(),
        Some(i) => doc.resolve(i).as_dict().cloned().ok_or("Malformed document information")?,
    };
    let trapped = match super::super::info_object(doc, b"Trapped").as_deref() {
        Some(Object::Name(n)) if n == b"True" => "True",
        Some(Object::Name(n)) if n == b"False" => "False",
        None if meta_trap.as_deref() == Some("True") => "True",
        None => "False",
        _ => return Err("The trapping state must be True or False".into()),
    };
    if meta_trap.is_some_and(|v| v != trapped) {
        return Err("Conflicting or unknown trapping states".into());
    }
    let old_title = prop(xmp::DC, "title");
    let title = old_title.clone().or_else(|| info(doc, "Title").filter(|s| !s.trim().is_empty())).unwrap_or_else(|| fallback.trim().to_owned());
    if title.is_empty() || title.len() > 32767 || !title.chars().all(craft_xml::is_xml_char) {
        return Err("A valid document title is required".into());
    }
    let date = pdf_date(now);
    let iso = xmp::iso_date(&date).ok_or("Invalid modification date")?;
    let mut print = El::new("rdf:Description")
        .with_attr("xmlns:rdf", RDF)
        .with_attr("rdf:about", "")
        .with_attr("xmlns:pdfxid", xmp::PDFX_ID)
        .with_attr("xmlns:pdf", PDF)
        .with_attr("xmlns:xmp", xmp::XMP_BASIC)
        .with_attr("xmlns:xmpMM", xmp::XMP_MM)
        .with_attr("xmlns:dc", xmp::DC)
        .with_attr("pdfxid:GTS_PDFXVersion", Level::X4.label())
        .with_attr("pdf:Trapped", trapped)
        .with_attr("xmp:ModifyDate", &iso)
        .with_attr("xmp:MetadataDate", &iso)
        .with_attr("xmpMM:VersionID", "1")
        .with_attr("xmpMM:RenditionClass", "default");
    let instance = instance_id(doc, now)?;
    print.set_attr("xmpMM:InstanceID", &instance);
    if prop(xmp::XMP_MM, "DocumentID").is_none() {
        print.set_attr("xmpMM:DocumentID", &instance);
    }
    if old_title.is_none() {
        print.push(
            El::new("dc:title").with_child(El::new("rdf:Alt").with_child(El::new("rdf:li").with_attr("xml:lang", "x-default").with_text(&title))),
        );
    }
    if prop(xmp::XMP_BASIC, "CreateDate").is_none() {
        let created = info(doc, "CreationDate").and_then(|v| xmp::iso_date(&v));
        if created.is_none() {
            fields.set("CreationDate", Object::String(PdfString::text(&date)));
        }
        print.set_attr("xmp:CreateDate", created.unwrap_or(iso));
    }
    let rdf = match index {
        Some(i) => tree.elements_mut().nth(i).ok_or("Missing RDF")?,
        None => &mut tree,
    };
    rdf.push(print);
    let packet = format!("<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n{}\n<?xpacket end=\"w\"?>", tree.to_xml());
    if packet.len() > xmp::MAX_XMP_BYTES || xmp::parse(&packet).is_none() {
        return Err("Could not write a valid, bounded XMP packet".into());
    }
    fields.set("ModDate", Object::String(PdfString::text(&date)));
    fields.set("Title", Object::String(PdfString::text(&title)));
    fields.set("Trapped", Object::name(trapped));
    fields.set("GTS_PDFXVersion", Object::String(PdfString::text(Level::X4.label())));
    fields.remove(b"GTS_PDFXConformance");
    let reference = doc.add(Object::Dict(fields));
    doc.trailer_mut().set("Info", Object::Ref(reference));
    let mut md = Dict::new();
    md.set("Type", Object::name("Metadata"));
    md.set("Subtype", Object::name("XML"));
    let reference = doc.add(Object::Stream(Stream::from_raw(md, packet.into_bytes())));
    cat.set("Metadata", Object::Ref(reference));
    Ok(())
}
