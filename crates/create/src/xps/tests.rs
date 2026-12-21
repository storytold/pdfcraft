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
    // §9.1.7.3's XOR array: B37..B30, B20, B21, B10, B11, B00..B03.
    let key = [
        guid[15], guid[14], guid[13], guid[12], guid[11], guid[10], guid[9], guid[8], guid[6], guid[7], guid[4], guid[5], guid[0], guid[1], guid[2],
        guid[3],
    ];
    let original = inter();
    let mut font = original.clone();
    for (index, byte) in font.iter_mut().take(32).enumerate() {
        *byte ^= key[index % key.len()];
    }
    let content = format!(
        r##"<Glyphs FontUri="../Resources/Fonts/{name}" FontRenderingEmSize="20" OriginX="50" OriginY="50" UnicodeString="Hi" Fill="#000000" />"##
    );
    let bytes = package(&content, &[(format!("Documents/1/Resources/Fonts/{name}"), OBFUSCATED, font.clone())]);
    let doc = xps_to_pdf("obfuscated.oxps", &bytes).unwrap();
    assert!(contents(&doc).contains("Tj"));
    // The fixture's key comes from the name as the spec writes it: the GUID bytes reversed.
    assert_eq!(super::glyphs::deobfuscate(&format!("Documents/1/Resources/Fonts/{name}"), &font).unwrap(), original);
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
    assert!(matches!(arc.figures[0].segments.first(), Some(super::geom::Segment::Cubic(..))));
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

#[test]
fn a_nested_geometry_group_is_read() {
    let el = craft_xml::parse(
        br##"<GeometryGroup xmlns="http://schemas.microsoft.com/xps/2005/06"><GeometryGroup><RectangleGeometry Rect="0,0,10,20" /></GeometryGroup></GeometryGroup>"##,
    )
    .unwrap();
    let mut resolve = |_: &str| None;
    let geometry = Geometry::from_data(Some(&el), None, &mut resolve).unwrap();
    assert_eq!(geometry.bounds(), Some((0.0, 0.0, 10.0, 20.0)), "the rectangle inside the nested group is kept");
}

#[test]
fn an_unstroked_segment_is_not_stroked_but_still_fills() {
    let el = craft_xml::parse(
        br##"<PathGeometry xmlns="http://schemas.microsoft.com/xps/2005/06"><PathFigure StartPoint="0,0"><PolyLineSegment Points="10,0" IsStroked="false" /><LineSegment Point="20,0" /></PathFigure></PathGeometry>"##,
    )
    .unwrap();
    let mut resolve = |_: &str| None;
    let geometry = Geometry::from_data(Some(&el), None, &mut resolve).unwrap();
    let stroke = geometry.path_ops(false);
    assert!(!stroke.contains("10 0 l"), "the unstroked segment is not stroked: {stroke}");
    assert!(stroke.contains("10 0 m"), "the stroke path breaks at it: {stroke}");
    assert!(stroke.contains("20 0 l"), "the next segment strokes: {stroke}");
    let fill = geometry.path_ops(true);
    assert!(fill.contains("10 0 l"), "the fill keeps it: {fill}");
}

#[test]
fn a_rounded_rectangle_leaves_its_corners_on_the_edges() {
    let el =
        craft_xml::parse(br##"<RectangleGeometry xmlns="http://schemas.microsoft.com/xps/2005/06" Rect="0,0,100,100" RadiusX="10" RadiusY="10" />"##)
            .unwrap();
    let mut resolve = |_: &str| None;
    let geometry = Geometry::from_data(Some(&el), None, &mut resolve).unwrap();
    let corner = geometry
        .figures
        .first()
        .and_then(|figure| {
            figure.segments.iter().find_map(|segment| match segment {
                super::geom::Segment::Cubic(points, _) => Some(*points),
                _ => None,
            })
        })
        .unwrap();
    // From (90,0) to (100,10): the first control leaves along y=0, the second arrives along x=100.
    assert!(corner[0].y.abs() < 1e-9, "the first control stays on the incoming edge: {corner:?}");
    assert!((corner[2].x - 100.0).abs() < 1e-9, "the second control stays on the outgoing edge: {corner:?}");
}

#[test]
fn a_render_transform_property_element_is_applied() {
    let content = r##"<Canvas>
        <Canvas.RenderTransform><MatrixTransform Matrix="2,0,0,2,0,0" /></Canvas.RenderTransform>
        <Path Fill="#000000" Data="M 0,0 L 10,0 10,10 z" />
    </Canvas>"##;
    let bytes = package(content, &[]);
    let doc = xps_to_pdf("transform.oxps", &bytes).unwrap();
    assert!(contents(&doc).contains("2 0 0 2 0 0 cm"));
}

#[test]
fn an_empty_clip_hides_its_content() {
    let content = r##"<Path Fill="#000000" Clip="F0" Data="M 0,0 L 10,0 10,10 z" />"##;
    let bytes = package(content, &[]);
    let doc = xps_to_pdf("clip.oxps", &bytes).unwrap();
    assert!(contents(&doc).contains("0 0 0 0 re W n"), "nothing can be inside an empty clip: {}", contents(&doc));
}

#[test]
fn a_dash_and_a_line_cap_that_one_pdf_cap_cannot_show_are_refused() {
    let content = r##"<Path Stroke="#000000" StrokeDashArray="2 2" StrokeStartLineCap="Round" StrokeEndLineCap="Round" Data="M 0,0 L 10,10" />"##;
    let bytes = package(content, &[]);
    let error = xps_to_pdf("caps.oxps", &bytes).unwrap_err().to_string();
    assert!(error.contains("caps"), "{error}");
    // An undashed round stroke is fine.
    let content = r##"<Path Stroke="#000000" StrokeStartLineCap="Round" StrokeEndLineCap="Round" Data="M 0,0 L 10,10" />"##;
    assert!(xps_to_pdf("caps.oxps", &package(content, &[])).is_ok());
}

#[test]
fn a_closed_stroke_closes_to_the_figure_start_across_an_unstroked_segment() {
    let el = craft_xml::parse(
        br##"<PathGeometry xmlns="http://schemas.microsoft.com/xps/2005/06"><PathFigure StartPoint="0,0" IsClosed="true"><LineSegment Point="10,0" /><LineSegment Point="10,10" IsStroked="false" /><LineSegment Point="0,10" /></PathFigure></PathGeometry>"##,
    )
    .unwrap();
    let mut resolve = |_: &str| None;
    let geometry = Geometry::from_data(Some(&el), None, &mut resolve).unwrap();
    let stroke = geometry.path_ops(false);
    // The closing edge runs from (0,10) back to the figure's start (0,0), not to the break.
    assert!(stroke.contains("0 10 l\n0 0 l"), "the closing edge targets the figure start: {stroke}");
    assert!(!stroke.trim_end().ends_with('h'), "no closepath to the break: {stroke}");
    assert!(geometry.path_ops(true).trim_end().ends_with('h'), "the fill still closes the figure");
    // Without a gap the closure and its joins are kept as `h`.
    let el = craft_xml::parse(
        br##"<PathGeometry xmlns="http://schemas.microsoft.com/xps/2005/06"><PathFigure StartPoint="0,0" IsClosed="true"><LineSegment Point="10,0" /><LineSegment Point="10,10" /><LineSegment Point="0,10" /></PathFigure></PathGeometry>"##,
    )
    .unwrap();
    let joined = Geometry::from_data(Some(&el), None, &mut resolve).unwrap();
    assert!(joined.path_ops(false).trim_end().ends_with('h'), "an ungapped closed stroke keeps h");
}

#[test]
fn a_gapped_closed_stroke_keeps_its_closing_edge_and_its_join_at_the_start() {
    let mut resolve = |_: &str| None;
    // The last segment is unstroked: the closing edge from (10,10) to (0,0) is still stroked.
    let el = craft_xml::parse(
        br##"<PathGeometry xmlns="http://schemas.microsoft.com/xps/2005/06"><PathFigure StartPoint="0,0" IsClosed="true"><LineSegment Point="10,0" /><LineSegment Point="10,10" IsStroked="false" /></PathFigure></PathGeometry>"##,
    )
    .unwrap();
    let stroke = Geometry::from_data(Some(&el), None, &mut resolve).unwrap().path_ops(false);
    assert!(stroke.contains("10 10 m\n0 0 l\n"), "the closing edge is stroked: {stroke}");
    // The edges either side of the start are one subpath through it, so they meet in a join.
    let el = craft_xml::parse(
        br##"<PathGeometry xmlns="http://schemas.microsoft.com/xps/2005/06"><PathFigure StartPoint="10,10" IsClosed="true"><LineSegment Point="110,10" /><LineSegment Point="110,110" IsStroked="false" /><LineSegment Point="10,110" /></PathFigure></PathGeometry>"##,
    )
    .unwrap();
    let stroke = Geometry::from_data(Some(&el), None, &mut resolve).unwrap().path_ops(false);
    assert!(stroke.contains("10 110 l\n10 10 l\n110 10 l\n"), "the stroke runs on through the start: {stroke}");
    assert!(!stroke.contains("10 10 m"), "no subpath starts at the start: {stroke}");
}

#[test]
fn an_unfilled_figure_does_not_bound_a_clip() {
    let clip = |figures: &str| {
        let content = format!(
            r##"<Canvas><Canvas.Clip><PathGeometry FillRule="EvenOdd">{figures}</PathGeometry></Canvas.Clip><Path Fill="#000000" Data="M 0,0 L 1,0 1,1 z" /></Canvas>"##
        );
        contents(&xps_to_pdf("clip.oxps", &package(&content, &[])).unwrap())
    };
    let outer = r##"<PathFigure StartPoint="0,0" IsClosed="true"><PolyLineSegment Points="100,0 100,100 0,100" /></PathFigure>"##;
    let inner = r##"<PathFigure StartPoint="25,25" IsClosed="true" IsFilled="false"><PolyLineSegment Points="75,25 75,75 25,75" /></PathFigure>"##;
    let content = clip(&format!("{outer}{inner}"));
    assert!(content.contains("100 100 l"), "the filled figure bounds the clip: {content}");
    assert!(!content.contains("25 25 m"), "the unfilled figure cuts no hole: {content}");
    let content = clip(inner);
    assert!(content.contains("0 0 0 0 re W n"), "a clip with no filled figure hides its content: {content}");
}

#[test]
fn an_unstroked_segment_is_not_painted_by_the_combined_fill_and_stroke() {
    let content = r##"<Path Fill="#FF0000" Stroke="#0000FF"><Path.Data><PathGeometry><PathFigure StartPoint="0,0" IsClosed="true"><LineSegment Point="10,0" /><LineSegment Point="10,10" IsStroked="false" /><LineSegment Point="0,10" /></PathFigure></PathGeometry></Path.Data></Path>"##;
    let doc = xps_to_pdf("unstroked.oxps", &package(content, &[])).unwrap();
    let content = contents(&doc);
    assert!(!content.contains("B*") && !content.contains("\nB\n"), "fill and stroke are separate: {content}");
    assert!(content.contains("f*"), "the fill paints: {content}");
    assert!(content.contains("\nS\n"), "the stroke paints separately: {content}");
}

#[test]
fn a_clip_keeps_an_unstroked_segment_in_its_boundary() {
    let content = r##"<Canvas><Canvas.Clip><PathGeometry><PathFigure StartPoint="0,0" IsClosed="true"><LineSegment Point="10,0" /><LineSegment Point="10,10" IsStroked="false" /><LineSegment Point="0,10" /></PathFigure></PathGeometry></Canvas.Clip><Path Fill="#000000" Data="M 0,0 L 10,0 10,10 0,10 z" /></Canvas>"##;
    let doc = xps_to_pdf("clip.oxps", &package(content, &[])).unwrap();
    let content = contents(&doc);
    assert!(content.contains("10 0 l\n10 10 l\n0 10 l\nh\n"), "the clip boundary is the whole square: {content}");
    assert!(!content.contains("10 10 m"), "the clip does not break at the unstroked segment: {content}");
}

#[test]
fn repeated_document_references_cannot_expand_past_the_page_limit() {
    let mut out = PackageOut::default();
    let mut root = RelsOut::default();
    root.add("fixedrepresentation", "FixedDocumentSequence.fdseq", false);
    out.rels("", &root);
    // One small document, referenced often enough to collect over the limit of pages.
    let references = "<DocumentReference Source=\"/Documents/1/FixedDocument.fdoc\"/>".repeat(4_000);
    out.xml_part(
        "FixedDocumentSequence.fdseq",
        SEQUENCE,
        format!(r##"<FixedDocumentSequence xmlns="http://schemas.microsoft.com/xps/2005/06">{references}</FixedDocumentSequence>"##).into_bytes(),
    );
    out.xml_part(
        "Documents/1/FixedDocument.fdoc",
        DOCUMENT,
        br##"<FixedDocument xmlns="http://schemas.microsoft.com/xps/2005/06"><PageContent Source="Pages/1.fpage"/><PageContent Source="Pages/2.fpage"/><PageContent Source="Pages/3.fpage"/></FixedDocument>"##
            .to_vec(),
    );
    let bytes = out.finish().unwrap();
    let error = xps_to_pdf("expansion.oxps", &bytes).unwrap_err().to_string();
    assert!(error.contains("FixedDocumentSequence.fdseq"), "the sequence is named: {error}");
    assert!(error.contains("too many fixed pages"), "{error}");
}

/// A document the sequence names many times is parsed once, also when it has no pages for the page limit to count.
#[test]
fn a_document_referenced_many_times_is_read_once() {
    let mut out = PackageOut::default();
    let mut root = RelsOut::default();
    root.add("fixedrepresentation", "FixedDocumentSequence.fdseq", false);
    out.rels("", &root);
    let references = "<DocumentReference Source=\"/Documents/1/FixedDocument.fdoc\"/>".repeat(500);
    out.xml_part(
        "FixedDocumentSequence.fdseq",
        SEQUENCE,
        format!(r##"<FixedDocumentSequence xmlns="http://schemas.microsoft.com/xps/2005/06">{references}</FixedDocumentSequence>"##).into_bytes(),
    );
    out.xml_part("Documents/1/FixedDocument.fdoc", DOCUMENT, br##"<FixedDocument xmlns="http://schemas.microsoft.com/xps/2005/06"/>"##.to_vec());
    let bytes = out.finish().unwrap();
    let before = super::DOCUMENTS_READ.with(std::cell::Cell::get);
    // It has no page to import, whatever that ends in.
    let _ = xps_to_pdf("empty.oxps", &bytes);
    assert_eq!(super::DOCUMENTS_READ.with(std::cell::Cell::get) - before, 1, "one document, one read");
}

#[test]
fn an_image_brush_transform_property_element_is_applied() {
    let mut img = craft_image_codecs::Image::from_u8(4, 2, craft_image_codecs::ChannelLayout::Rgb, vec![200; 24]).unwrap();
    img.meta.dpi = Some((144.0, 144.0));
    let png = craft_image_codecs::encode(&img, craft_image_codecs::Format::Png, &craft_image_codecs::EncodeOptions::default()).unwrap();
    let content = r##"<Path Data="M 0,0 L 100,0 100,100 0,100 z"><Path.Fill><ImageBrush ImageSource="../Resources/Images/dot.png" Viewbox="0,0,2,1" ViewboxUnits="Absolute" Viewport="0,0,100,100" ViewportUnits="Absolute"><ImageBrush.Transform><MatrixTransform Matrix="1,0,0,1,5,5" /></ImageBrush.Transform></ImageBrush></Path.Fill></Path>"##;
    let bytes = package(content, &[("Documents/1/Resources/Images/dot.png".to_string(), "image/png", png)]);
    let doc = xps_to_pdf("image-transform.oxps", &bytes).unwrap();
    assert!(contents(&doc).contains("5 138.3333 cm"), "the brush transform moved the image by 5,5: {}", contents(&doc));
}

#[test]
fn small_matrix_coefficients_keep_their_significant_digits() {
    use super::geom::num;
    // A scale that shrinks a 100,000-unit path to 5.1 units keeps its 51, not a rounded 0.0001.
    for value in [0.000051, -0.000051, 0.00001, 1.23e-9, 5e-38] {
        let parsed: f64 = num(value).parse().unwrap();
        assert!((parsed - value).abs() <= value.abs() * 1e-5, "{value} became {}", num(value));
        assert!(!num(value).contains('e'), "no exponent notation: {}", num(value));
    }
    // Coordinates keep four decimals.
    assert_eq!(num(816.123456), "816.1235");
}

#[test]
fn sibling_resource_references_are_not_counted_as_nesting() {
    // Twenty children of one group each refer to a resource: no reference sits inside another.
    let children = r##"<PathGeometry Figures="{StaticResource Dot}" />"##.repeat(20);
    let content = format!(
        r##"<Canvas><Canvas.Resources><ResourceDictionary><PathGeometry x:Key="Dot" Figures="M 0,0 L 1,0 1,1 z" /></ResourceDictionary></Canvas.Resources><Path Fill="#000000"><Path.Data><GeometryGroup>{children}</GeometryGroup></Path.Data></Path></Canvas>"##
    );
    let doc = xps_to_pdf("siblings.oxps", &package(&content, &[])).unwrap();
    let drawn = contents(&doc);
    assert_eq!(drawn.matches(" m\n").count(), 20, "every child is drawn: {drawn}");
    // A resource that refers to itself is still refused.
    let looping =
        craft_xml::parse(br##"<PathGeometry xmlns="http://schemas.microsoft.com/xps/2005/06" Figures="{StaticResource Loop}" />"##).unwrap();
    let mut resolve = |key: &str| (key == "Loop").then(|| looping.clone());
    assert!(Geometry::from_data(Some(&looping), None, &mut resolve).is_err());
}

/// Groups that each refer several times to the next one multiply at every level: a short chain, well inside the nesting
/// limit, is refused by the work it asks for, without doing that work.
#[test]
fn geometry_resources_that_multiply_are_refused() {
    const LEVELS: usize = 12;
    let parse = |xml: &str| craft_xml::parse(xml.replacen('>', r##" xmlns="http://schemas.microsoft.com/xps/2005/06">"##, 1).as_bytes()).unwrap();
    let mut resources: Vec<craft_xml::El> = (1..=LEVELS)
        .map(|next| {
            parse(&format!("<GeometryGroup>{}</GeometryGroup>", format!(r##"<PathGeometry Figures="{{StaticResource {next}}}" />"##).repeat(2)))
        })
        .collect();
    let dot = parse(r##"<PathGeometry><PathFigure StartPoint="0,0"><PolyLineSegment Points="1,0 1,1" /></PathFigure></PathGeometry>"##);
    resources.push(dot);
    let first = parse(r##"<PathGeometry Figures="{StaticResource 0}"></PathGeometry>"##);
    let read = |resources: &[craft_xml::El]| {
        let mut lookups = 0usize;
        let geometry = Geometry::from_data(Some(&first), None, &mut |key: &str| {
            lookups += 1;
            resources.get(key.parse::<usize>().ok()?).cloned()
        });
        (geometry, lookups)
    };
    // Twelve levels of two are 4,096 figures, which draw.
    let (drawn, _) = read(&resources);
    assert_eq!(drawn.unwrap().figures.len(), 1 << LEVELS);
    // A hundred references a level would be 100^12.
    for (i, group) in resources.iter_mut().take(LEVELS).enumerate() {
        let child = format!(r##"<PathGeometry Figures="{{StaticResource {}}}" />"##, i + 1);
        *group = parse(&format!("<GeometryGroup>{}</GeometryGroup>", child.repeat(100)));
    }
    let (refused, lookups) = read(&resources);
    assert!(refused.is_err(), "refused after {lookups} lookups");
    assert!(lookups < 100usize.pow(4), "the refusal comes early: {lookups} lookups");
}

#[test]
fn malformed_segment_point_lists_and_rectangles_are_errors() {
    let geometry = |figure: &str| {
        let xml = format!(
            r##"<PathGeometry xmlns="http://schemas.microsoft.com/xps/2005/06"><PathFigure StartPoint="0,0">{figure}</PathFigure></PathGeometry>"##
        );
        let el = craft_xml::parse(xml.as_bytes()).unwrap();
        Geometry::from_data(Some(&el), None, &mut |_: &str| None)
    };
    assert!(geometry(r##"<LineSegment Point="1,1" />"##).is_ok());
    assert!(geometry(r##"<LineSegment Point="1,1 2,2" />"##).is_err(), "a second point is not dropped");
    assert!(geometry(r##"<BezierSegment Point1="1,1" Point2="2,2 3,3" Point3="4,4" />"##).is_err());
    assert!(geometry(r##"<PolyBezierSegment Points="1,1 2,2 3,3" />"##).is_ok());
    assert!(geometry(r##"<PolyBezierSegment Points="1,1 2,2 3,3 4,4" />"##).is_err(), "a part curve is not dropped");
    assert!(geometry(r##"<PolyQuadraticBezierSegment Points="1,1 2,2 3,3" />"##).is_err());
    let rectangle = |rect: &str| {
        let xml = format!(r##"<RectangleGeometry xmlns="http://schemas.microsoft.com/xps/2005/06" Rect="{rect}" RadiusX="2" RadiusY="2" />"##);
        Geometry::from_data(Some(&craft_xml::parse(xml.as_bytes()).unwrap()), None, &mut |_: &str| None)
    };
    assert!(rectangle("0,0,10,10").is_ok());
    assert!(rectangle("0,0,-10,10").is_err() && rectangle("0,0,10,-10").is_err(), "a negative size is malformed");
}

#[test]
fn path_opacity_over_a_fill_and_stroke_painted_apart_is_refused() {
    let convert = |attrs: &str| {
        let content = format!(r##"<Path Data="M 0,0 L 10,0 10,10 z" StrokeThickness="2" {attrs} />"##);
        xps_to_pdf("opacity.oxps", &package(&content, &[]))
    };
    // Painted together (one `B`), or with no stroke to overlap, the opacity is right.
    assert!(convert(r##"Opacity="0.5" Fill="#FF0000" Stroke="#0000FF""##).is_ok());
    assert!(convert(r##"Opacity="0.5" Fill="#FF0000""##).is_ok());
    // Fill and stroke of different alphas paint apart: they would overlap twice as opaque.
    let error = convert(r##"Opacity="0.5" Fill="#80FF0000" Stroke="#0000FF""##).unwrap_err().to_string();
    assert!(error.contains("Opacity"), "{error}");
    assert!(convert(r##"Fill="#80FF0000" Stroke="#0000FF""##).is_ok(), "without Opacity each paints with its own alpha");
}
