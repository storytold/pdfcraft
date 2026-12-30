//! GeoTIFFs written by the tests themselves, made into PDFs, saved, reopened and read back.

use std::sync::Arc;

use craft_tiff::{ByteOrder, IfdBuilder, ImageData, TiffWriter, Value, tags};
use pdfcraft_cos::{Dict, Document, Object, SaveOptions, write_full};

use super::{GEO_DOUBLE_PARAMS, GEO_KEY_DIRECTORY, GeoUnsupported, MODEL_PIXEL_SCALE, MODEL_TIEPOINT, MODEL_TRANSFORMATION};
use crate::{ImagePage, ImageResolution, from_images_georeferenced, from_images_with};

const A4: (f64, f64) = (595.28, 841.89);

/// The directory of a `w` × `h` eight-bit grey image at `dpi` (across, down), with `extra` tags.
fn directory(w: u32, h: u32, dpi: (u32, u32), extra: &[(u16, Value)]) -> IfdBuilder {
    let mut ifd = IfdBuilder::new()
        .with(tags::IMAGE_WIDTH, Value::Long(vec![w]))
        .with(tags::IMAGE_LENGTH, Value::Long(vec![h]))
        .with(tags::BITS_PER_SAMPLE, Value::Short(vec![8]))
        .with(tags::COMPRESSION, Value::Short(vec![1]))
        .with(tags::PHOTOMETRIC, Value::Short(vec![1]))
        .with(tags::SAMPLES_PER_PIXEL, Value::Short(vec![1]))
        .with(tags::X_RESOLUTION, Value::Rational(vec![(dpi.0, 1)]))
        .with(tags::Y_RESOLUTION, Value::Rational(vec![(dpi.1, 1)]))
        .with(tags::RESOLUTION_UNIT, Value::Short(vec![2]));
    for (tag, value) in extra {
        ifd.set(*tag, value.clone());
    }
    // A ramp of greys, so the image is not stored as black and white.
    ifd.set_image(ImageData::Strips { rows_per_strip: h, strips: vec![(0..w * h).map(|i| (i % 251) as u8).collect()] });
    ifd
}

fn tiff(w: u32, h: u32, dpi: (u32, u32), extra: &[(u16, Value)]) -> Vec<u8> {
    TiffWriter::new(ByteOrder::Little, false).write(&[directory(w, h, dpi, extra)]).unwrap()
}

/// A GeoKey directory (GeoTIFF 1.1) of keys whose values are shorts held in the directory.
fn geo_keys(keys: &[(u16, u16)]) -> Value {
    let mut dir = vec![1, 1, 1, keys.len() as u16];
    for (id, value) in keys {
        dir.extend([*id, 0, 1, *value]);
    }
    Value::Short(dir)
}

/// Geographic (1024 = 2), pixels as areas (1025 = 1), WGS 84 (2048 = 4326).
const WGS_84_AREAS: [(u16, u16); 3] = [(1024, 2), (1025, 1), (2048, 4326)];

/// Raster (`i`, `j`) at longitude `lon` and latitude `lat`, each pixel `sx` degrees wide and `sy` high.
#[derive(Clone, Copy)]
struct Placed {
    i: f64,
    j: f64,
    lon: f64,
    lat: f64,
    sx: f64,
    sy: f64,
}

impl Placed {
    fn tags(self, keys: &[(u16, u16)]) -> Vec<(u16, Value)> {
        vec![
            (GEO_KEY_DIRECTORY, geo_keys(keys)),
            (MODEL_TIEPOINT, Value::Double(vec![self.i, self.j, 0.0, self.lon, self.lat, 0.0])),
            (MODEL_PIXEL_SCALE, Value::Double(vec![self.sx, self.sy, 0.0])),
        ]
    }

    /// The latitude and longitude of raster point (`column`, `row`), by the GeoTIFF rule.
    fn ground(self, column: f64, row: f64) -> (f64, f64) {
        (self.lat - (row - self.j) * self.sy, self.lon + (column - self.i) * self.sx)
    }
}

/// A raster over part of Rome, its tiepoint at the upper left corner.
const ROME: Placed = Placed { i: 0.0, j: 0.0, lon: 12.25, lat: 42.0, sx: 0.0025, sy: 0.00125 };

fn reopen(doc: &Document) -> Document {
    Document::open(Arc::new(write_full(doc, &SaveOptions::default()).unwrap())).unwrap()
}

fn saved(doc: &Document) -> Vec<u8> {
    write_full(doc, &SaveOptions::default()).unwrap()
}

fn page(doc: &Document, index: usize) -> Dict {
    let pages = doc.get(doc.root().unwrap()).as_dict().unwrap().reference(b"Pages").unwrap();
    let kids = doc.get(pages).as_dict().unwrap().get(b"Kids").unwrap().as_array().unwrap().clone();
    doc.resolve(&kids[index]).as_dict().cloned().unwrap()
}

fn reals(doc: &Document, dict: &Dict, key: &[u8]) -> Vec<f64> {
    doc.resolve(dict.get(key).unwrap_or_else(|| panic!("no /{}", String::from_utf8_lossy(key))))
        .as_array()
        .unwrap()
        .iter()
        .map(|o| doc.resolve(o).as_f64().unwrap())
        .collect()
}

/// The rectangle `[x0, y0, x1, y1]` the page's content stream draws its image in: the `cm`
/// before `Do` maps the image's unit square there.
fn image_rect(doc: &Document, page: &Dict) -> [f64; 4] {
    let Object::Stream(s) = &*doc.resolve(page.get(b"Contents").unwrap()) else { panic!("no content stream") };
    let text = String::from_utf8_lossy(&s.decoded().unwrap()).into_owned();
    let n: Vec<f64> = text.split_whitespace().skip(1).take(6).map(|t| t.parse().unwrap()).collect();
    assert!(text.starts_with("q ") && text.contains(" cm /Im0 Do") && n[1] == 0.0 && n[2] == 0.0, "an upright image: {text}");
    [n[4], n[5], n[4] + n[0], n[5] + n[3]]
}

/// A page's one viewport, as a reader would use it.
struct Viewport {
    bbox: Vec<f64>,
    bounds: Vec<f64>,
    gpts: Vec<f64>,
    lpts: Vec<f64>,
    epsg: Option<i64>,
}

fn viewport(doc: &Document, page: &Dict) -> Viewport {
    let list = doc.resolve(page.get(b"VP").expect("the page has viewports")).as_array().unwrap().clone();
    assert_eq!(list.len(), 1, "one viewport for one image");
    let vp = doc.resolve(&list[0]).as_dict().cloned().unwrap();
    assert_eq!(vp.name(b"Type"), Some(&b"Viewport"[..]));
    let measure = doc.resolve(vp.get(b"Measure").unwrap()).as_dict().cloned().unwrap();
    assert_eq!((measure.name(b"Type"), measure.name(b"Subtype")), (Some(&b"Measure"[..]), Some(&b"GEO"[..])));
    let gcs = doc.resolve(measure.get(b"GCS").unwrap()).as_dict().cloned().unwrap();
    assert_eq!(gcs.name(b"Type"), Some(&b"GEOGCS"[..]), "a geographic coordinate system");
    Viewport {
        bbox: reals(doc, &vp, b"BBox"),
        bounds: reals(doc, &measure, b"Bounds"),
        gpts: reals(doc, &measure, b"GPTS"),
        lpts: reals(doc, &measure, b"LPTS"),
        epsg: gcs.int(b"EPSG"),
    }
}

/// `a·u + b·v + c` through three `(u, v, value)` samples.
fn plane(s: [(f64, f64, f64); 3]) -> impl Fn(f64, f64) -> f64 {
    let [(u0, v0, z0), (u1, v1, z1), (u2, v2, z2)] = s;
    let det = (u1 - u0) * (v2 - v0) - (u2 - u0) * (v1 - v0);
    assert!(det.abs() > 1e-12, "the first three points are not on one line");
    let a = ((z1 - z0) * (v2 - v0) - (z2 - z0) * (v1 - v0)) / det;
    let b = ((u1 - u0) * (z2 - z0) - (u2 - u0) * (z1 - z0)) / det;
    move |u, v| z0 + a * (u - u0) + b * (v - v0)
}

impl Viewport {
    /// The latitude and longitude of a page point, the way the dictionaries define it: the
    /// point's place in the unit square of `/BBox`, then the plane through the `/LPTS` points
    /// and the `/GPTS` values paired with them (latitude first).
    fn ground(&self, x: f64, y: f64) -> (f64, f64) {
        assert_eq!((self.gpts.len(), self.lpts.len()), (8, 8), "four points, paired");
        let [x0, y0, x1, y1] = self.bbox[..] else { panic!("a /BBox of four numbers") };
        let (u, v) = ((x - x0) / (x1 - x0), (y - y0) / (y1 - y0));
        let sample = |k: usize, value: usize| (self.lpts[2 * k], self.lpts[2 * k + 1], self.gpts[2 * k + value]);
        let lat = plane([sample(0, 0), sample(1, 0), sample(2, 0)]);
        let lon = plane([sample(0, 1), sample(1, 1), sample(2, 1)]);
        // The fourth pair agrees with the other three, or the pairs are out of step.
        let (fu, fv) = (self.lpts[6], self.lpts[7]);
        assert!((lat(fu, fv) - self.gpts[6]).abs() < 1e-9 && (lon(fu, fv) - self.gpts[7]).abs() < 1e-9, "the fourth point is off the plane");
        (lat(u, v), lon(u, v))
    }
}

/// The page point where raster point (`column`, `row`) of a `w` × `h` image is drawn: rows run
/// down the image and y runs up the page.
fn drawn_at(rect: [f64; 4], (w, h): (u32, u32), column: f64, row: f64) -> (f64, f64) {
    (rect[0] + (rect[2] - rect[0]) * column / f64::from(w), rect[3] - (rect[3] - rect[1]) * row / f64::from(h))
}

/// Checks, on the saved and reopened `doc`, that the corners and the centre of the `w` × `h`
/// image on `page_index`, and a point off its diagonals, lie where `placed` puts them.
fn assert_registered(doc: &Document, page_index: usize, (w, h): (u32, u32), placed: Placed, what: &str) {
    let doc = reopen(doc);
    assert_eq!(doc.version(), "2.0", "{what}: geospatial measure dictionaries are PDF 2.0");
    let page = page(&doc, page_index);
    let rect = image_rect(&doc, &page);
    let vp = viewport(&doc, &page);
    assert_eq!(vp.epsg, Some(4326), "{what}");
    // The numbers the content stream states, which are rounded to the thousandth of a point.
    for (b, r) in vp.bbox.iter().zip(rect) {
        assert!((b - r).abs() < 1e-9, "{what}: the viewport is the image's rectangle: {:?} and {rect:?}", vp.bbox);
    }
    let media = reals(&doc, &page, b"MediaBox");
    assert!(
        vp.bbox[0] >= media[0] && vp.bbox[1] >= media[1] && vp.bbox[2] <= media[2] + 1e-6 && vp.bbox[3] <= media[3] + 1e-6,
        "{what}: inside the page"
    );
    assert!(vp.bounds.chunks(2).all(|p| (0.0..=1.0).contains(&p[0]) && (0.0..=1.0).contains(&p[1])), "{what}: bounds in the unit square");
    let (fw, fh) = (f64::from(w), f64::from(h));
    for (column, row) in [(0.0, 0.0), (fw, 0.0), (fw, fh), (0.0, fh), (fw / 2.0, fh / 2.0), (fw / 4.0, fh * 0.9)] {
        let (x, y) = drawn_at(rect, (w, h), column, row);
        let (lat, lon) = vp.ground(x, y);
        let (want_lat, want_lon) = placed.ground(column, row);
        assert!(
            (lat - want_lat).abs() < 1e-9 && (lon - want_lon).abs() < 1e-9,
            "{what}: raster ({column}, {row}) at page ({x}, {y}) reads {lat}, {lon}; it is at {want_lat}, {want_lon}"
        );
    }
    // Every bound, mapped the same way, is a point of the raster's own extent.
    let (north, west) = placed.ground(0.0, 0.0);
    let (south, east) = placed.ground(fw, fh);
    for p in vp.bounds.chunks(2) {
        let (x, y) = (vp.bbox[0] + p[0] * (vp.bbox[2] - vp.bbox[0]), vp.bbox[1] + p[1] * (vp.bbox[3] - vp.bbox[1]));
        let (lat, lon) = vp.ground(x, y);
        assert!(lat > south - 1e-9 && lat < north + 1e-9 && lon > west - 1e-9 && lon < east + 1e-9, "{what}: a bound off the raster: {lat}, {lon}");
    }
}

#[test]
fn every_corner_and_the_centre_of_a_georeferenced_image_read_their_own_latitude_and_longitude() {
    let (w, h) = (40, 30);
    // A tiepoint in the middle of the raster, not at its corner.
    let middle = Placed { i: 20.0, j: 15.0, lon: -70.5, lat: -33.25, sx: 0.01, sy: 0.02 };
    let cases = [
        ("a page the size of the image", (72, 72), ROME, ImageResolution::Embedded, ImagePage::Image),
        ("more dots per inch across than down", (300, 150), ROME, ImageResolution::Embedded, ImagePage::Image),
        ("a resolution chosen for it", (72, 72), ROME, ImageResolution::Dpi(1200.0), ImagePage::Image),
        ("scaled onto a sheet, with margins above and below", (72, 72), ROME, ImageResolution::Embedded, ImagePage::fixed(A4, false)),
        ("a sheet turned to the image, with margins left and right", (150, 300), ROME, ImageResolution::Embedded, ImagePage::fixed(A4, true)),
        ("a tiepoint inside the raster, south and west", (96, 96), middle, ImageResolution::Embedded, ImagePage::fixed((300.0, 500.0), false)),
    ];
    for (what, dpi, placed, resolution, sheet) in cases {
        let file = tiff(w, h, dpi, &placed.tags(&WGS_84_AREAS));
        let (doc, report) = from_images_georeferenced(&[("map.tif".into(), file)], resolution, sheet).unwrap();
        assert_eq!(report.len(), 1, "{what}");
        let extent = report[0].outcome.unwrap_or_else(|why| panic!("{what}: not kept: {why}"));
        let ((north, west), (south, east)) = (placed.ground(0.0, 0.0), placed.ground(f64::from(w), f64::from(h)));
        for (got, want) in [(extent.north, north), (extent.west, west), (extent.south, south), (extent.east, east)] {
            assert!((got - want).abs() < 1e-9, "{what}: the reported extent {extent:?}");
        }
        assert_registered(&doc, 0, (w, h), placed, what);
    }
}

#[test]
fn an_image_too_large_for_a_page_is_registered_where_it_is_drawn_after_shrinking() {
    // 30 000 px at 72 dpi is past the 14 400 pt a page side may be: the image is drawn smaller.
    let (w, h) = (30_000, 2);
    let placed = Placed { sx: 0.001, ..ROME };
    let file = tiff(w, h, (72, 72), &placed.tags(&WGS_84_AREAS));
    let (doc, report) = from_images_georeferenced(&[("strip.tif".into(), file)], ImageResolution::Embedded, ImagePage::Image).unwrap();
    assert!(report[0].outcome.is_ok(), "{report:?}");
    assert_registered(&doc, 0, (w, h), placed, "a shrunk strip");
}

#[test]
fn only_the_page_of_the_geotiff_is_registered_among_other_images() {
    let png = {
        let img = craft_image_codecs::Image::from_u8(4, 2, craft_image_codecs::ChannelLayout::Rgb, vec![200; 24]).unwrap();
        craft_image_codecs::encode(&img, craft_image_codecs::Format::Png, &craft_image_codecs::EncodeOptions::default()).unwrap()
    };
    let images = [
        ("photo.png".to_string(), png),
        ("scan.tif".to_string(), tiff(4, 2, (72, 72), &[])),
        ("map.tif".to_string(), tiff(40, 30, (72, 72), &ROME.tags(&WGS_84_AREAS))),
    ];
    let (doc, report) = from_images_georeferenced(&images, ImageResolution::Embedded, ImagePage::Image).unwrap();
    assert_eq!(report.iter().map(|g| (g.name.as_str(), g.page, g.outcome.is_ok())).collect::<Vec<_>>(), [("map.tif", 2, true)]);
    assert_registered(&doc, 2, (40, 30), ROME, "the third page");
    let doc = reopen(&doc);
    assert!(!page(&doc, 0).contains(b"VP") && !page(&doc, 1).contains(b"VP"), "the other pages have no viewport");
}

#[test]
fn a_reduced_resolution_copy_does_not_make_a_geotiff_several_images() {
    let overview = directory(20, 15, (72, 72), &[(tags::NEW_SUBFILE_TYPE, Value::Long(vec![1]))]);
    let file = TiffWriter::new(ByteOrder::Little, false).write(&[directory(40, 30, (72, 72), &ROME.tags(&WGS_84_AREAS)), overview]).unwrap();
    let (doc, report) = from_images_georeferenced(&[("map.tif".into(), file)], ImageResolution::Embedded, ImagePage::Image).unwrap();
    assert!(report[0].outcome.is_ok(), "{report:?}");
    assert_registered(&doc, 0, (40, 30), ROME, "a raster with an overview");
}

/// What `from_images_georeferenced` reports for a 40 × 30 TIFF with these tags, after checking
/// that a file whose georeferencing is not kept is the file `from_images_with` makes.
fn outcome_of(extra: &[(u16, Value)]) -> Option<Result<(), GeoUnsupported>> {
    outcome_of_file(tiff(40, 30, (72, 72), extra))
}

fn outcome_of_file(file: Vec<u8>) -> Option<Result<(), GeoUnsupported>> {
    let images = [("map.tif".to_string(), file)];
    let (doc, report) = from_images_georeferenced(&images, ImageResolution::Embedded, ImagePage::fixed(A4, true)).unwrap();
    assert!(report.len() <= 1, "one file, at most one report: {report:?}");
    let outcome = report.first().map(|g| g.outcome.map(|_| ()));
    if outcome != Some(Ok(())) {
        let plain = from_images_with(&images, ImageResolution::Embedded, ImagePage::fixed(A4, true)).unwrap();
        assert_eq!(saved(&doc), saved(&plain), "placed as an ordinary image: {outcome:?}");
    }
    outcome
}

#[test]
fn a_tiff_without_geotiff_tags_is_the_same_file_as_before() {
    assert_eq!(outcome_of(&[]), None, "nothing to report for an ordinary TIFF");
    // Asking for no georeferencing gives the ordinary file from a GeoTIFF too.
    let images = [("map.tif".to_string(), tiff(40, 30, (72, 72), &ROME.tags(&WGS_84_AREAS)))];
    let plain = reopen(&from_images_with(&images, ImageResolution::Embedded, ImagePage::Image).unwrap());
    assert!(!page(&plain, 0).contains(b"VP"));
    let ordinary =
        reopen(&from_images_with(&[("scan.tif".to_string(), tiff(40, 30, (72, 72), &[]))], ImageResolution::Embedded, ImagePage::Image).unwrap());
    assert_eq!(plain.version(), ordinary.version(), "and the version an ordinary TIFF gets");
}

#[test]
fn georeferencing_that_is_not_supported_is_named_and_the_image_placed_as_an_ordinary_one() {
    use GeoUnsupported::{MissingKeys, NoPlacement, NotNorthUp, OtherCrs, OutOfRange, Projected, RasterType, SeveralTiepoints, Transformed, Turned};
    let with_keys = |keys: &[(u16, u16)]| ROME.tags(keys);
    let also = |tag: u16, value: Value| {
        let mut tags = ROME.tags(&WGS_84_AREAS);
        tags.retain(|(t, _)| *t != tag);
        tags.push((tag, value));
        tags
    };
    let without = |tag: u16| {
        let mut tags = ROME.tags(&WGS_84_AREAS);
        tags.retain(|(t, _)| *t != tag);
        tags
    };
    let far_north = Placed { lat: 90.5, ..ROME };
    let far_east = Placed { lon: 179.95, ..ROME };
    let cases = vec![
        ("UTM zone 33N", with_keys(&[(1024, 1), (1025, 1), (3072, 32633)]), Projected),
        ("a geocentric model", with_keys(&[(1024, 3), (1025, 1), (2048, 4978)]), OtherCrs),
        ("NAD83", with_keys(&[(1024, 2), (1025, 1), (2048, 4269)]), OtherCrs),
        ("a user-defined system", with_keys(&[(1024, 2), (1025, 1), (2048, 32767)]), OtherCrs),
        ("WGS 84 in grads", with_keys(&[(1024, 2), (1025, 1), (2048, 4326), (2054, 9105)]), OtherCrs),
        ("WGS 84 from Paris", with_keys(&[(1024, 2), (1025, 1), (2048, 4326), (2051, 8903)]), OtherCrs),
        ("pixels as points", with_keys(&[(1024, 2), (1025, 2), (2048, 4326)]), RasterType),
        ("no model type", with_keys(&[(1025, 1), (2048, 4326)]), MissingKeys),
        ("no coordinate system", with_keys(&[(1024, 2), (1025, 1)]), MissingKeys),
        ("a tiepoint and scale but no keys", without(GEO_KEY_DIRECTORY), MissingKeys),
        ("a transformation matrix", also(MODEL_TRANSFORMATION, Value::Double(vec![0.0; 16])), Transformed),
        (
            "two tiepoints",
            also(MODEL_TIEPOINT, Value::Double(vec![0.0, 0.0, 0.0, 12.25, 42.0, 0.0, 40.0, 30.0, 0.0, 12.35, 41.9, 0.0])),
            SeveralTiepoints,
        ),
        ("no tiepoint", without(MODEL_TIEPOINT), NoPlacement),
        ("no pixel scale", without(MODEL_PIXEL_SCALE), NoPlacement),
        ("south up", also(MODEL_PIXEL_SCALE, Value::Double(vec![0.0025, -0.00125, 0.0])), NotNorthUp),
        ("east and west swapped", also(MODEL_PIXEL_SCALE, Value::Double(vec![-0.0025, 0.00125, 0.0])), NotNorthUp),
        ("turned by its Orientation tag", also(tags::ORIENTATION, Value::Short(vec![6])), Turned),
        ("north of the pole", far_north.tags(&WGS_84_AREAS), OutOfRange),
        ("across the 180th meridian", far_east.tags(&WGS_84_AREAS), OutOfRange),
    ];
    for (what, tags, why) in cases {
        assert_eq!(outcome_of(&tags), Some(Err(why)), "{what}");
    }
    // Keys that only repeat what EPSG:4326 means change nothing, nor does a missing raster type.
    for degrees in [9102, 9122] {
        let spelled_out = with_keys(&[(1024, 2), (2048, 4326), (2050, 6326), (2051, 8901), (2054, degrees), (2056, 7030)]);
        assert_eq!(outcome_of(&spelled_out), Some(Ok(())), "angular unit {degrees}");
    }
}

#[test]
fn a_geotiff_of_several_images_is_not_registered_and_says_so_once() {
    let second = directory(40, 30, (72, 72), &[]);
    let file = TiffWriter::new(ByteOrder::Little, false).write(&[directory(40, 30, (72, 72), &ROME.tags(&WGS_84_AREAS)), second]).unwrap();
    let images = [("atlas.tif".to_string(), file)];
    let (doc, report) = from_images_georeferenced(&images, ImageResolution::Embedded, ImagePage::Image).unwrap();
    assert_eq!(report.iter().map(|g| (g.page, g.outcome)).collect::<Vec<_>>(), [(0, Err(GeoUnsupported::SeveralImages))]);
    assert_eq!(saved(&doc), saved(&from_images_with(&images, ImageResolution::Embedded, ImagePage::Image).unwrap()), "both pages as before");
    // The same when only a later image carries the tags.
    let first = directory(40, 30, (72, 72), &[]);
    let file = TiffWriter::new(ByteOrder::Little, false).write(&[first, directory(40, 30, (72, 72), &ROME.tags(&WGS_84_AREAS))]).unwrap();
    assert_eq!(outcome_of_file(file), Some(Err(GeoUnsupported::SeveralImages)));
}

#[test]
fn damaged_geotiff_tags_are_refused_and_the_image_still_placed() {
    use GeoUnsupported::Malformed;
    let keys = |dir: Vec<u16>| {
        let mut tags = ROME.tags(&WGS_84_AREAS);
        tags[0] = (GEO_KEY_DIRECTORY, Value::Short(dir));
        tags
    };
    let tie = |value: Value| vec![ROME.tags(&WGS_84_AREAS)[0].clone(), (MODEL_TIEPOINT, value), ROME.tags(&WGS_84_AREAS)[2].clone()];
    let scale = |value: Value| vec![ROME.tags(&WGS_84_AREAS)[0].clone(), ROME.tags(&WGS_84_AREAS)[1].clone(), (MODEL_PIXEL_SCALE, value)];
    let good: Vec<u16> = vec![1, 1, 1, 3, 1024, 0, 1, 2, 1025, 0, 1, 1, 2048, 0, 1, 4326];
    let with = |change: &dyn Fn(&mut Vec<u16>)| {
        let mut dir = good.clone();
        change(&mut dir);
        keys(dir)
    };
    let cases: Vec<(&str, Vec<(u16, Value)>)> = vec![
        ("a directory shorter than its header", keys(vec![1, 1])),
        ("a count of keys the directory does not hold", with(&|d| d[3] = u16::MAX)),
        ("an unknown directory version", with(&|d| d[0] = 2)),
        ("an unknown key revision", with(&|d| d[1] = 9)),
        ("a minor revision after 1.1", with(&|d| d[2] = 2)),
        ("a key given twice", with(&|d| d[8] = 1024)),
        ("a model type of several values", with(&|d| d[6] = 2)),
        ("a coordinate system held in another tag", with(&|d| d[13] = 34737)),
        ("a key pointing at a tag that holds no key values", with(&|d| d[9] = 258)),
        ("a key past the end of the doubles", {
            let mut tags = with(&|d| {
                d[3] = 4;
                d.extend([2057, GEO_DOUBLE_PARAMS, 2, 0]);
            });
            tags.push((GEO_DOUBLE_PARAMS, Value::Double(vec![6_378_137.0])));
            tags
        }),
        (
            "a directory of longs",
            vec![
                (GEO_KEY_DIRECTORY, Value::Long(good.iter().map(|v| u32::from(*v)).collect())),
                ROME.tags(&[])[1].clone(),
                ROME.tags(&[])[2].clone(),
            ],
        ),
        ("a tiepoint of floats", tie(Value::Float(vec![0.0, 0.0, 0.0, 12.25, 42.0, 0.0]))),
        ("a tiepoint cut short", tie(Value::Double(vec![0.0, 0.0, 0.0, 12.25]))),
        ("a tiepoint and a half", tie(Value::Double(vec![0.0; 9]))),
        ("a tiepoint that is not a number", tie(Value::Double(vec![0.0, 0.0, 0.0, f64::NAN, 42.0, 0.0]))),
        ("an infinite tiepoint", tie(Value::Double(vec![0.0, 0.0, 0.0, 12.25, f64::INFINITY, 0.0]))),
        ("a tiepoint whose raster place overflows", tie(Value::Double(vec![-f64::MAX, 0.0, 0.0, f64::MAX, 42.0, 0.0]))),
        ("a pixel scale of two numbers", scale(Value::Double(vec![0.0025, 0.00125]))),
        ("a pixel scale of rationals", scale(Value::Rational(vec![(1, 400), (1, 800), (0, 1)]))),
        ("a pixel of no width", scale(Value::Double(vec![0.0, 0.00125, 0.0]))),
        ("a pixel of no height", scale(Value::Double(vec![0.0025, 0.0, 0.0]))),
        ("a pixel too small to move the edge", scale(Value::Double(vec![1e-300, 0.00125, 0.0]))),
        ("a pixel scale that is not a number", scale(Value::Double(vec![f64::NAN, 0.00125, 0.0]))),
    ];
    for (what, tags) in cases {
        assert_eq!(outcome_of(&tags), Some(Err(Malformed)), "{what}");
    }
}

/// Every prefix of a GeoTIFF, and the file with each byte in turn set to 0x00, 0xFF and 0x80:
/// reading the georeferencing of none of them may panic, nor may registering what was read.
#[test]
fn a_geotiff_cut_short_or_overwritten_anywhere_never_panics() {
    let file = tiff(4, 2, (72, 72), &ROME.tags(&WGS_84_AREAS));
    let mut kept = 0usize;
    let mut read = |bytes: &[u8]| {
        if let Some(Ok(raster)) = super::read(bytes)
            && let Ok(extent) = raster.extent((4, 2))
        {
            assert!(extent.north > extent.south && extent.east > extent.west, "{extent:?}");
            assert!(super::viewport([0.0, 0.0, 4.0, 2.0], &extent).is_ok());
            kept += 1;
        }
    };
    for end in 0..=file.len() {
        read(&file[..end]);
    }
    for at in 0..file.len() {
        for byte in [0x00, 0xFF, 0x80] {
            let mut damaged = file.clone();
            damaged[at] = byte;
            read(&damaged);
        }
    }
    assert!(kept > 0, "the whole file, at least, is read");
}

/// Replace a classic little-endian TIFF offset with one outside the file.
fn break_offset(file: &mut [u8], tag: Option<u16>) {
    let order = ByteOrder::Little;
    let offset = order.read_u32(file, 4).unwrap();
    let dir = craft_tiff::directory_entries(file, u64::from(offset), order, false, 8192).unwrap();
    let at = match tag {
        Some(id) => dir.positions().find(|&at| order.read_u16(file, at) == Some(id)).unwrap() + 8,
        None => dir.positions().last().unwrap() + 12,
    };
    file[at..at + 4].copy_from_slice(&u32::MAX.to_le_bytes());
}

#[test]
fn review_damaged_transform_cannot_be_ignored() {
    let mut tags = ROME.tags(&WGS_84_AREAS);
    tags.push((MODEL_TRANSFORMATION, Value::Double(vec![0.; 16])));
    let mut file = tiff(40, 30, (72, 72), &tags);
    break_offset(&mut file, Some(MODEL_TRANSFORMATION));
    assert_eq!(outcome_of_file(file), Some(Err(GeoUnsupported::Malformed)));
}

#[test]
fn review_a_dropped_key_directory_still_gets_a_report() {
    let mut file = tiff(40, 30, (72, 72), &[(GEO_KEY_DIRECTORY, geo_keys(&WGS_84_AREAS))]);
    break_offset(&mut file, Some(GEO_KEY_DIRECTORY));
    assert_eq!(outcome_of_file(file), Some(Err(GeoUnsupported::Malformed)));
}

#[test]
fn review_the_next_directory_must_be_readable() {
    for tags in [vec![], ROME.tags(&WGS_84_AREAS)] {
        let mut file = tiff(40, 30, (72, 72), &tags);
        break_offset(&mut file, None);
        let info = craft_image_codecs::tiff_info(&file).unwrap();
        assert!(!info.complete && info.pages.len() == 1);
        assert_eq!(outcome_of_file(file), (!tags.is_empty()).then_some(Err(GeoUnsupported::Malformed)));
    }
}

fn citation(count: u16, offset: u16, value: Option<Value>) -> Vec<(u16, Value)> {
    let mut tags = ROME.tags(&WGS_84_AREAS);
    tags[0].1 = Value::Short(vec![1, 1, 1, 4, 1024, 0, 1, 2, 1025, 0, 1, 1, 1026, super::GEO_ASCII_PARAMS, count, offset, 2048, 0, 1, 4326]);
    if let Some(value) = value {
        tags.push((super::GEO_ASCII_PARAMS, value));
    }
    tags
}

#[test]
fn review_citation_storage_must_exist() {
    for tags in [citation(10, u16::MAX, None), citation(3, 0, Some(Value::Byte(vec![65, 124, 0])))] {
        assert_eq!(outcome_of(&tags), Some(Err(GeoUnsupported::Malformed)));
    }
}

#[test]
fn review_citation_checks_the_original_field_length() {
    let text = || Some(Value::Ascii("A|B|".into()));
    assert_eq!(outcome_of(&citation(2, 2, text())), Some(Ok(())));
    for tags in [citation(0, 0, text()), citation(6, 0, text()), citation(2, u16::MAX, text())] {
        assert_eq!(outcome_of(&tags), Some(Err(GeoUnsupported::Malformed)));
    }
    // A replacement character in the decoded string must not enlarge the TIFF field.
    let mut file = tiff(40, 30, (72, 72), &citation(6, 0, text()));
    let at = file.windows(5).position(|w| w == b"A|B|\0").unwrap();
    file[at] = 0xff;
    assert_eq!(outcome_of_file(file), Some(Err(GeoUnsupported::Malformed)));
}

#[test]
fn review_clamping_must_leave_an_area() {
    let placed = |lon, lat, sx, sy| Placed { lon, lat, sx, sy, ..ROME }.tags(&WGS_84_AREAS);
    for tags in
        [placed(180., 45., 5e-12, 0.1), placed(180. + 5e-10, 45., 5e-12, 0.1), placed(13., -90., 0.1, 5e-12), placed(13., 90. + 5e-10, 0.1, 5e-12)]
    {
        assert_eq!(outcome_of(&tags), Some(Err(GeoUnsupported::Malformed)));
    }
    assert_eq!(outcome_of(&placed(179. + 5e-10, 90., 0.025, 0.1)), Some(Ok(())));
}

#[test]
fn geotiff_tags_after_thousands_of_other_tags_are_still_read() {
    // More entries than the TIFF reader takes from a directory by default, all before the
    // GeoTIFF tags, in a directory the image codec still reads.
    let mut tags: Vec<(u16, Value)> = (1000..10_000).map(|id| (id, Value::Short(vec![1]))).collect();
    tags.extend(ROME.tags(&WGS_84_AREAS));
    assert_eq!(outcome_of(&tags), Some(Ok(())), "the georeferencing is kept, not passed over in silence");
    tags.push((MODEL_TRANSFORMATION, Value::Double(vec![0.; 16])));
    assert_eq!(outcome_of(&tags), Some(Err(GeoUnsupported::Transformed)), "and one that is not carried says why");
}
