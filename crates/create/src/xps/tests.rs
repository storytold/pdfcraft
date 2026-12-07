//! Tests for the OpenXPS converter: packages built here, never binary fixtures.

use craft_opc::{PackageOut, RelsOut};
use pdfcraft_cos::{Dict, Document};

use super::geom::{FillRule, Geometry, parse_abbreviated};
use super::{is_xps, xps_to_pdf};

const SEQUENCE: &str = "application/vnd.ms-package.xps-fixeddocumentsequence+xml";
const DOCUMENT: &str = "application/vnd.ms-package.xps-fixeddocument+xml";
const PAGE: &str = "application/vnd.ms-package.xps-fixedpage+xml";
const OPEN_TYPE: &str = "application/vnd.ms-opentype";
const OBFUSCATED: &str = "application/vnd.ms-package.obfuscated-opentype";

/// A one-page OpenXPS package whose page is `content` and which also carries `extra` parts.
fn package(content: &str, extra: &[(String, &str, Vec<u8>)]) -> Vec<u8> {
    let mut out = PackageOut::default();
    let mut root = RelsOut::default();
    root.add("fixedrepresentation", "FixedDocumentSequence.fdseq", false);
    out.rels("", &root);
    out.xml_part(
        "FixedDocumentSequence.fdseq",
        SEQUENCE,
        r##"<FixedDocumentSequence xmlns="http://schemas.microsoft.com/xps/2005/06"><DocumentReference Source="/Documents/1/FixedDocument.fdoc"/></FixedDocumentSequence>"##
            .to_string()
            .into_bytes(),
    );
    out.xml_part(
        "Documents/1/FixedDocument.fdoc",
        DOCUMENT,
        r##"<FixedDocument xmlns="http://schemas.microsoft.com/xps/2005/06"><PageContent Source="Pages/1.fpage"/></FixedDocument>"##
            .as_bytes()
            .to_vec(),
    );
    out.xml_part(
        "Documents/1/Pages/1.fpage",
        PAGE,
        format!(r##"<FixedPage xmlns="http://schemas.microsoft.com/xps/2005/06" Width="816" Height="1056">{content}</FixedPage>"##).into_bytes(),
    );
    for (name, content_type, bytes) in extra {
        out.binary(name, content_type, bytes.clone());
    }
    out.finish().unwrap()
}

/// The page dictionaries of `doc`.
fn pages(doc: &Document) -> Vec<Dict> {
    let pages = doc.get(doc.root().unwrap()).as_dict().unwrap().reference(b"Pages").unwrap();
    let kids = doc.get(pages).as_dict().unwrap().get(b"Kids").unwrap().as_array().unwrap().clone();
    kids.iter().map(|kid| doc.resolve(kid).as_dict().cloned().unwrap()).collect()
}

/// The decoded content stream of the first page.
fn contents(doc: &Document) -> String {
    let page = pages(doc).into_iter().next().unwrap();
    let contents = page.reference(b"Contents").unwrap();
    match doc.get(contents).as_ref() {
        pdfcraft_cos::Object::Stream(stream) => String::from_utf8_lossy(&stream.decoded().unwrap()).into_owned(),
        other => panic!("the page content is not a stream: {other:?}"),
    }
}

/// The first page's resource dictionary entry `key`.
fn resource(doc: &Document, key: &[u8]) -> Dict {
    pages(doc).into_iter().next().unwrap().get(b"Resources").unwrap().as_dict().unwrap().get(key).unwrap().as_dict().unwrap().clone()
}

/// The font the tests use.
fn inter() -> Vec<u8> {
    include_bytes!("../../../../assets/fonts/Inter-Regular.ttf").to_vec()
}

#[test]
fn open_xps_is_recognized_by_name_and_zip_header() {
    assert!(is_xps("a.oxps", b"PK\x03\x04rest"));
    assert!(is_xps("A.XPS", b"PK\x03\x04rest"));
    assert!(!is_xps("a.pdf", b"%PDF-1.7"));
    assert!(!is_xps("a.docx", b"PK\x03\x04rest"));
    assert!(!is_xps("a.oxps", b"not a zip"));
}

#[test]
fn a_page_with_a_path_and_glyphs_becomes_a_pdf_page() {
    let font = inter();
    let content = r##"
        <Path Fill="#FF0000" Data="M 100,100 L 300,100 L 200,300 Z">
            <Path.Stroke><SolidColorBrush Color="#0000FF" /></Path.Stroke>
        </Path>
        <Glyphs FontUri="../Resources/Fonts/Inter.ttf" FontRenderingEmSize="24" OriginX="100" OriginY="400" UnicodeString="Hi" Fill="#000000" />
    "##;
    let bytes = package(content, &[("Documents/1/Resources/Fonts/Inter.ttf".to_string(), OPEN_TYPE, font)]);
    let doc = xps_to_pdf("test.oxps", &bytes).unwrap();
    let page = pages(&doc).into_iter().next().unwrap();
    let media: Vec<f64> = page.get(b"MediaBox").unwrap().as_array().unwrap().iter().map(|o| o.as_f64().unwrap()).collect();
    assert_eq!(media, [0.0, 0.0, 612.0, 792.0], "816×1056 at 1/96 inch are 612×792 points");
    let content = contents(&doc);
    assert!(content.contains("100 100 m"), "the path moved to its start: {content}");
    assert!(content.contains("300 100 l"), "the path has its line: {content}");
    assert!(content.contains("B*"), "the even-odd default fills and strokes it: {content}");
    assert!(content.contains("Tj"), "the glyph run is shown: {content}");
    assert!(!resource(&doc, b"Font").is_empty(), "the embedded font is a page resource");
}

#[test]
fn an_obfuscated_font_is_deobfuscated() {
    // A GUID B00..B37 = 11 22 33 44 55 66 77 88 99 AA BB CC DD EE FF 00 names the part
    // B03B02B01B00-B11B10-B21B20-B30B31-B32B33B34B35B36B37; the XOR key is its bytes reversed.
    let guid = [0x11u8, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF, 0x00];
    let name = "44332211-6655-8877-99AA-BBCCDDEEFF00.odttf";
    let mut key = guid;
    key.reverse();
    let mut font = inter();
    for (index, byte) in font.iter_mut().take(32).enumerate() {
        *byte ^= key[index % key.len()];
    }
    let content = format!(
        r##"<Glyphs FontUri="../Resources/Fonts/{name}" FontRenderingEmSize="20" OriginX="50" OriginY="50" UnicodeString="Hi" Fill="#000000" />"##
    );
    let bytes = package(&content, &[(format!("Documents/1/Resources/Fonts/{name}"), OBFUSCATED, font)]);
    let doc = xps_to_pdf("obfuscated.oxps", &bytes).unwrap();
    assert!(contents(&doc).contains("Tj"));
}

#[test]
fn resources_and_render_transforms_are_applied() {
    let content = r##"
        <Canvas RenderTransform="2,0,0,2,0,0">
            <Canvas.Resources>
                <ResourceDictionary>
                    <SolidColorBrush x:Key="Red" Color="#FF0000" />
                    <PathGeometry x:Key="Triangle" Figures="M 0,0 L 10,0 10,10 z" />
                </ResourceDictionary>
            </Canvas.Resources>
            <Path Fill="{StaticResource Red}" Data="{StaticResource Triangle}" />
        </Canvas>
    "##;
    let bytes = package(content, &[]);
    let doc = xps_to_pdf("resources.oxps", &bytes).unwrap();
    let content = contents(&doc);
    assert!(content.contains("2 0 0 2 0 0 cm"), "the canvas transform is applied: {content}");
    assert!(content.contains("1 0 0 rg"), "the resource brush is red: {content}");
    assert!(content.contains("10 10 l"), "the resource geometry is the triangle: {content}");
}

#[test]
fn glyph_indices_set_advances_offsets_and_clusters() {
    let font = inter();
    let content = r##"<Glyphs FontUri="../Resources/Fonts/Inter.ttf" FontRenderingEmSize="10" OriginX="100" OriginY="100" UnicodeString="Hi" Indices=";,500,30,40" Fill="#000000" />"##;
    let bytes = package(content, &[("Documents/1/Resources/Fonts/Inter.ttf".to_string(), OPEN_TYPE, font.clone())]);
    let doc = xps_to_pdf("indices.oxps", &bytes).unwrap();
    assert_eq!(contents(&doc).matches("Tj").count(), 2, "one entry per glyph");
    // (2:1) replaces both code units of "Hi" with one glyph.
    let gid = {
        use skrifa::MetadataProvider;
        let f = skrifa::FontRef::new(&font).unwrap();
        f.charmap().map('H').unwrap().to_u32()
    };
    let content = format!(
        r##"<Glyphs FontUri="../Resources/Fonts/Inter.ttf" FontRenderingEmSize="10" OriginX="100" OriginY="100" UnicodeString="Hi" Indices="(2:1){gid}" Fill="#000000" />"##
    );
    let bytes = package(&content, &[("Documents/1/Resources/Fonts/Inter.ttf".to_string(), OPEN_TYPE, font)]);
    let doc = xps_to_pdf("cluster.oxps", &bytes).unwrap();
    assert_eq!(contents(&doc).matches("Tj").count(), 1, "one glyph for the cluster");
}

#[test]
fn a_package_without_a_fixed_representation_is_refused() {
    let mut out = PackageOut::default();
    out.xml_part("Documents/1/Pages/1.fpage", PAGE, b"<FixedPage/>".to_vec());
    let bytes = out.finish().unwrap();
    let error = xps_to_pdf("empty.oxps", &bytes).unwrap_err().to_string();
    assert!(error.contains("FixedDocumentSequence"), "{error}");
}

#[test]
fn an_unsupported_brush_is_refused_by_name() {
    let content = r##"<Path Data="M 0,0 L 10,10"><Path.Fill><VisualBrush /></Path.Fill></Path>"##;
    let bytes = package(content, &[]);
    let error = xps_to_pdf("visual.oxps", &bytes).unwrap_err().to_string();
    assert!(error.contains("VisualBrush"), "{error}");
    assert!(error.contains("page 1"), "the page is named: {error}");
}

#[test]
fn hostile_bytes_are_an_error_not_a_crash() {
    for bytes in [b"PK\x03\x04garbage".as_slice(), b"PK\x03\x04\x14\x00\x00\x00\x08\x00".as_slice(), b"", b"%PDF-1.7"] {
        assert!(xps_to_pdf("hostile.oxps", bytes).is_err());
    }
    // A valid ZIP that is not an OPC package.
    let zip = PackageOut::default().finish().unwrap();
    assert!(xps_to_pdf("plain.oxps", &zip).is_err());
}

#[test]
fn the_abbreviated_geometry_syntax_is_read() {
    let geometry = parse_abbreviated("F1 M 10,10 L 20,10 20,20 z").unwrap();
    assert_eq!(geometry.fill_rule, FillRule::NonZero);
    assert_eq!(geometry.figures.len(), 1);
    let figure = &geometry.figures[0];
    assert!(figure.closed);
    assert_eq!(figure.segments.len(), 2, "an omitted command repeats: {figure:?}");
    // Relative commands are offsets from the current point.
    let relative = parse_abbreviated("M 10,10 l 5,0 0,5").unwrap();
    assert_eq!(relative.figures[0].segments.len(), 2);
    // A smooth curve reflects the previous control point.
    let smooth = parse_abbreviated("M 0,0 C 10,0 20,10 30,10 S 50,20 60,10").unwrap();
    assert_eq!(smooth.figures[0].segments.len(), 2);
    // An arc becomes cubic segments.
    let arc = parse_abbreviated("M 0,0 A 10,10 0 0 1 20,0").unwrap();
    assert!(matches!(arc.figures[0].segments.first(), Some(super::geom::Segment::Cubic(_))));
    assert!(parse_abbreviated("M 0,0 K 1,2").is_err(), "an unknown command is an error");
    assert!(parse_abbreviated("M 0").is_err(), "a half point is an error");
}

#[test]
fn a_geometry_element_and_its_bounds_are_read() {
    let el = craft_xml::parse(
        br##"<PathGeometry xmlns="http://schemas.microsoft.com/xps/2005/06" FillRule="NonZero"><PathFigure StartPoint="0,0" IsClosed="true"><PolyLineSegment Points="10,0 10,10" /></PathFigure></PathGeometry>"##,
    )
    .unwrap();
    let mut resolve = |_: &str| None;
    let geometry = Geometry::from_data(Some(&el), None, &mut resolve).unwrap();
    assert_eq!(geometry.fill_rule, FillRule::NonZero);
    assert_eq!(geometry.bounds(), Some((0.0, 0.0, 10.0, 10.0)));
}

#[test]
fn an_image_brush_paints_an_image_xobject() {
    // A 4×2 RGB PNG at 144 dpi, as the other Create tests make them.
    let mut img = craft_image_codecs::Image::from_u8(4, 2, craft_image_codecs::ChannelLayout::Rgb, vec![200; 24]).unwrap();
    img.meta.dpi = Some((144.0, 144.0));
    let png = craft_image_codecs::encode(&img, craft_image_codecs::Format::Png, &Default::default()).unwrap();
    let content = r##"<Path Data="M 0,0 L 100,0 100,100 0,100 z"><Path.Fill><ImageBrush ImageSource="../Resources/Images/dot.png" Viewbox="0,0,2,1" ViewboxUnits="Absolute" Viewport="0,0,100,100" ViewportUnits="Absolute" /></Path.Fill></Path>"##;
    let bytes = package(content, &[("Documents/1/Resources/Images/dot.png".to_string(), "image/png", png)]);
    let doc = xps_to_pdf("image.oxps", &bytes).unwrap();
    assert!(contents(&doc).contains("Do"), "the image is painted");
    assert!(!resource(&doc, b"XObject").is_empty(), "the image is a page resource");
}
