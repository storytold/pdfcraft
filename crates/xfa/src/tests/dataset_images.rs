use super::*;
use base64::Engine as _;

const PATH: &str = "form[0].page1[0].photo[0]";

fn with_photo(attributes: &str, content: &str) -> String {
    fields_template(&format!("<form><page1><photo {attributes}>{content}</photo></page1></form>"))
}

#[test]
fn character_encoded_data_preserves_xml_characters_as_single_bytes() {
    let attributes = r#"xfa:contentType="image/gif" xfa:transferEncoding="cdata""#;
    let data = parse_datasets(&with_photo(attributes, "&#xC0;<![CDATA[ ]]>A&#9;")).unwrap();
    let path = som_to_path(PATH);
    let node = data.get(&path).unwrap();
    assert_eq!(node.picture_bytes().unwrap().unwrap().as_ref(), &[0xc0, b' ', b'A', b'\t']);
    assert_eq!(node.text, "À A\t");
    let data = parse_datasets(&with_photo(attributes, "&#x100;")).unwrap();
    assert!(data.get(&path).unwrap().picture_bytes().is_err());
}

#[test]
fn a_linked_picture_keeps_the_encoding_for_later_inline_values() {
    let xml = with_photo(r##"xfa:contentType="image/gif" href="#Badge" xfa:transferEncoding="cdata""##, "");
    let mut data = parse_datasets(&xml).unwrap();
    let path = som_to_path(PATH);
    data.apply(&crate::data::DataOp::Value { path: path.clone(), text: "À A\t".into() });
    assert_eq!(data.get(&path).unwrap().picture_bytes().unwrap().unwrap().as_ref(), &[0xc0, b' ', b'A', b'\t']);
}

#[test]
fn inline_picture_data_does_not_spend_the_link_budget() {
    let xml = with_photo(r#"xfa:contentType="Image/PNG" href="Badge" xfa:transferEncoding="cdata""#, "&#xC0;A");
    let mut data = parse_datasets(&xml).unwrap();
    let mut requested = Vec::new();
    data.resolve_picture_links(&mut |href| {
        requested.push(href.to_owned());
        None
    });
    assert!(requested.is_empty());
    assert_eq!(data.get(&som_to_path(PATH)).unwrap().picture_bytes().unwrap().unwrap().as_ref(), &[0xc0, b'A']);
}

#[test]
fn an_xdp_fragment_supplies_the_bound_image_in_layout() {
    let xml = with_photo(r##"xfa:contentType="image/gif" href="#Badge""##, "");
    let content = base64::engine::general_purpose::STANDARD.encode(TINY_GIF);
    let xml = xml.replace("</xdp:xdp>", &format!("<resources><image id='Badge'>{content}</image></resources></xdp:xdp>"));
    let form = layout_xml(&xml).unwrap();
    // The field and the static logo both show the GIF. The field's template default was PNG.
    let gifs = form.pages[0].items.iter().filter(|i| matches!(i, Item::Image { data, .. } if data.as_slice() == TINY_GIF)).count();
    assert_eq!(gifs, 2);
}

#[test]
fn data_can_reference_a_pdf_name_but_an_unavailable_link_is_reported() {
    let doc = Document::open(Arc::new(crate::fixtures::linked_image_shell_with(b"<< /Names [(Badge) 8 0 R] >>", b"<< >>"))).unwrap();
    let path = som_to_path(PATH);
    for href in ["Badge", "#Badge"] {
        let xml = with_photo(&format!(r#"xfa:contentType="image/png" href="{href}""#), "");
        let mut data = parse_datasets(&xml).unwrap();
        crate::linked_images::resolve_for(None, Some(&mut data), &doc);
        assert_eq!(data.get(&path).unwrap().picture_bytes().unwrap().unwrap().as_ref(), tiny_png());
    }
    for href in ["#missing", "https://example.invalid/badge.png", "file:///badge.png"] {
        let xml = with_photo(&format!(r#"xfa:contentType="image/png" href="{href}""#), "");
        let mut data = parse_datasets(&xml).unwrap();
        crate::linked_images::resolve_for(None, Some(&mut data), &doc);
        let (tpl, _) = parse(&xml).unwrap();
        assert!(layout(&tpl, Some(&data)).unwrap().warnings.iter().any(|w| w.contains("referenced picture")));
    }
}

#[test]
fn replacing_a_linked_picture_keeps_attributes_and_reopens_as_inline_data() {
    let attributes =
        format!(r##"xmlns:xd="{XFA_NS}" xmlns:a="urn:form" a:note="A &amp; B" href="#old" xd:transferEncoding="cdata" xd:contentType="image/png""##);
    let paired = with_photo(&attributes, "");
    for xml in [paired.clone(), paired.replace("></photo>", "/>")] {
        let mut doc = Document::open(Arc::new(shell(&xml))).unwrap();
        render_into(&mut doc).unwrap();
        let path = som_to_path(PATH);
        assert!(crate::data::write_data_image(&mut doc, &path, "image/gif", TINY_GIF, None).unwrap().written);
        let bytes = write_incremental(&doc, &SaveOptions::default()).unwrap();
        let doc = Document::open(Arc::new(bytes)).unwrap();
        let xdp = crate::read_packets(&doc).unwrap().unwrap().xdp;
        let xml = crate::xml::Document::parse(&xdp).unwrap();
        let photo = xml.descendants().find(|n| n.is_element() && n.tag_name().name() == "photo").unwrap();
        assert_eq!(photo.attribute("href"), Some("#old"));
        assert_eq!(photo.attribute(("urn:form", "note")), Some("A & B"));
        assert_eq!(photo.attribute((XFA_NS, "contentType")), Some("image/gif"));
        assert_eq!(photo.attribute((XFA_NS, "transferEncoding")), Some("base64"));
        assert_eq!(crate::data_of(&doc).unwrap().get(&path).unwrap().picture_bytes().unwrap().unwrap().as_ref(), TINY_GIF);
    }
}
