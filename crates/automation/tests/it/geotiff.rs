//! `doc_create` from a GeoTIFF: the saved PDF maps the image's page points to the ground the
//! GeoTIFF put them on, and georeferencing that is not carried is said in the result.
use std::sync::Arc;

use craft_tiff::{ByteOrder, IfdBuilder, ImageData, TiffWriter, Value, tags};
use pdfcraft_automation::{Automation, Content};
use pdfcraft_cos::{Dict, Document, Object};
use serde_json::{Value as Json, json};

const W: u32 = 40;
const H: u32 = 30;
/// The longitude and latitude of the raster's upper left corner, and the degrees a pixel spans.
const WEST: f64 = 12.25;
const NORTH: f64 = 42.0;
const DEGREES_PER_COLUMN: f64 = 0.0025;
const DEGREES_PER_ROW: f64 = 0.00125;

/// A 40 × 30 grey TIFF at 72 dpi; with `keys`, a GeoTIFF placed by one tiepoint at its upper
/// left corner and a pixel scale, its GeoKey directory holding those short-valued keys.
fn tiff(keys: Option<&[(u16, u16)]>) -> Vec<u8> {
    let mut ifd = IfdBuilder::new()
        .with(tags::IMAGE_WIDTH, Value::Long(vec![W]))
        .with(tags::IMAGE_LENGTH, Value::Long(vec![H]))
        .with(tags::BITS_PER_SAMPLE, Value::Short(vec![8]))
        .with(tags::COMPRESSION, Value::Short(vec![1]))
        .with(tags::PHOTOMETRIC, Value::Short(vec![1]))
        .with(tags::SAMPLES_PER_PIXEL, Value::Short(vec![1]))
        .with(tags::X_RESOLUTION, Value::Rational(vec![(72, 1)]))
        .with(tags::Y_RESOLUTION, Value::Rational(vec![(72, 1)]))
        .with(tags::RESOLUTION_UNIT, Value::Short(vec![2]));
    if let Some(keys) = keys {
        let mut dir = vec![1, 1, 1, keys.len() as u16];
        for (id, value) in keys {
            dir.extend([*id, 0, 1, *value]);
        }
        ifd.set(34735, Value::Short(dir));
        ifd.set(33922, Value::Double(vec![0.0, 0.0, 0.0, WEST, NORTH, 0.0]));
        ifd.set(33550, Value::Double(vec![DEGREES_PER_COLUMN, DEGREES_PER_ROW, 0.0]));
    }
    ifd.set_image(ImageData::Strips { rows_per_strip: H, strips: vec![(0..W * H).map(|i| (i % 251) as u8).collect()] });
    TiffWriter::new(ByteOrder::Little, false).write(&[ifd]).unwrap()
}

/// Geographic, pixels as areas, WGS 84 (EPSG:4326).
const WGS_84: [(u16, u16); 3] = [(1024, 2), (1025, 1), (2048, 4326)];
/// Projected, pixels as areas, WGS 84 / UTM zone 33N (EPSG:32633).
const UTM_33N: [(u16, u16); 3] = [(1024, 1), (1025, 1), (3072, 32633)];

fn workdir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("pdfcraft-geotiff-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("map.tif"), tiff(Some(&WGS_84))).unwrap();
    std::fs::write(dir.join("utm.tif"), tiff(Some(&UTM_33N))).unwrap();
    std::fs::write(dir.join("scan.tif"), tiff(None)).unwrap();
    dir
}

fn ok(a: &mut Automation, tool: &str, args: Json) -> Json {
    match a.call(tool, &args) {
        Ok(mut c) => match c.remove(0) {
            Content::Json(v) => v,
            other => panic!("{tool}: expected JSON, got {other:?}"),
        },
        Err(e) => panic!("{tool} {args}: {e}"),
    }
}

fn page(doc: &Document, index: usize) -> Dict {
    let pages = doc.get(doc.root().unwrap()).as_dict().unwrap().reference(b"Pages").unwrap();
    let kids = doc.get(pages).as_dict().unwrap().get(b"Kids").unwrap().as_array().unwrap().clone();
    doc.resolve(&kids[index]).as_dict().cloned().unwrap()
}

fn reals(doc: &Document, dict: &Dict, key: &[u8]) -> Vec<f64> {
    doc.resolve(dict.get(key).unwrap()).as_array().unwrap().iter().map(|o| doc.resolve(o).as_f64().unwrap()).collect()
}

/// Creates a PDF from `paths` on A4 sheets, saves it as `out`, and returns the tool's result
/// with the saved file's bytes.
fn create_and_save(a: &mut Automation, dir: &std::path::Path, paths: &[&str], out: &str) -> (Json, Vec<u8>) {
    let created = ok(a, "doc_create", json!({ "from": "images", "paths": paths, "page_size": "A4", "page_turn": false }));
    ok(a, "doc_save", json!({ "doc": created["doc"], "path": out }));
    (created, std::fs::read(dir.join(out)).unwrap())
}

#[test]
fn a_geotiff_made_into_a_pdf_keeps_its_place_on_the_ground_once_saved_and_reopened() {
    let dir = workdir("kept");
    let mut a = Automation::new().with_root(&dir).unwrap();
    let (created, bytes) = create_and_save(&mut a, &dir, &["scan.tif", "map.tif"], "map.pdf");
    let geo = created["georeferencing"].as_array().unwrap_or_else(|| panic!("the result reports georeferencing: {created}"));
    assert_eq!(geo.len(), 1, "only the GeoTIFF is reported: {created}");
    assert_eq!((geo[0]["file"].as_str(), geo[0]["page"].as_u64(), geo[0]["kept"].as_bool()), (Some("map.tif"), Some(2), Some(true)), "{created}");
    let bound = |side: &str| geo[0]["bounds"][side].as_f64().unwrap();
    let (east, south) = (WEST + f64::from(W) * DEGREES_PER_COLUMN, NORTH - f64::from(H) * DEGREES_PER_ROW);
    for (got, want) in [(bound("north"), NORTH), (bound("west"), WEST), (bound("south"), south), (bound("east"), east)] {
        assert!((got - want).abs() < 1e-9, "{created}");
    }

    assert!(bytes.starts_with(b"%PDF-2.0"), "the saved file says PDF 2.0");
    let doc = Document::open(Arc::new(bytes)).unwrap();
    assert!(!page(&doc, 0).contains(b"VP"), "the ordinary TIFF's page has no viewport");
    let map = page(&doc, 1);
    // Where the page draws the image: scaled onto the sheet and centred, so with margins.
    let Object::Stream(content) = &*doc.resolve(map.get(b"Contents").unwrap()) else { panic!("no content stream") };
    let text = String::from_utf8_lossy(&content.decoded().unwrap()).into_owned();
    let n: Vec<f64> = text.split_whitespace().skip(1).take(6).map(|t| t.parse().unwrap()).collect();
    let (x0, y0, x1, y1) = (n[4], n[5], n[4] + n[0], n[5] + n[3]);
    assert!(y0 > 1.0 && n[0] > f64::from(W), "scaled up, with a margin below: {text}");

    let list = doc.resolve(map.get(b"VP").expect("the GeoTIFF's page has a viewport")).as_array().unwrap().clone();
    let vp = doc.resolve(&list[0]).as_dict().cloned().unwrap();
    let measure = doc.resolve(vp.get(b"Measure").unwrap()).as_dict().cloned().unwrap();
    assert_eq!(measure.name(b"Subtype"), Some(&b"GEO"[..]));
    let (bbox, gpts, lpts) = (reals(&doc, &vp, b"BBox"), reals(&doc, &measure, b"GPTS"), reals(&doc, &measure, b"LPTS"));
    assert_eq!((gpts.len(), lpts.len()), (8, 8));
    // Each registered point, taken from the unit square of the /BBox to the page, is the page
    // point of a raster corner, and its latitude and longitude are that corner's.
    for k in 0..4 {
        let (x, y) = (bbox[0] + lpts[2 * k] * (bbox[2] - bbox[0]), bbox[1] + lpts[2 * k + 1] * (bbox[3] - bbox[1]));
        let (column, row) = ((x - x0) / (x1 - x0) * f64::from(W), (y1 - y) / (y1 - y0) * f64::from(H));
        let (lat, lon) = (NORTH - row * DEGREES_PER_ROW, WEST + column * DEGREES_PER_COLUMN);
        assert!((gpts[2 * k] - lat).abs() < 1e-9 && (gpts[2 * k + 1] - lon).abs() < 1e-9, "point {k} at page ({x}, {y}): {gpts:?}");
    }
    // The four points are the image's four corners, each once.
    let mut corners: Vec<(i64, i64)> = lpts.chunks(2).map(|p| (p[0].round() as i64, p[1].round() as i64)).collect();
    corners.sort_unstable();
    assert_eq!(corners, [(0, 0), (0, 1), (1, 0), (1, 1)], "{lpts:?}");
    assert!((bbox[0] - x0).abs() < 1e-6 && (bbox[1] - y0).abs() < 1e-6 && (bbox[2] - x1).abs() < 1e-6 && (bbox[3] - y1).abs() < 1e-6, "{bbox:?}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn georeferencing_that_is_not_kept_is_said_and_an_ordinary_tiff_says_nothing() {
    let dir = workdir("not-kept");
    let mut a = Automation::new().with_root(&dir).unwrap();
    let (plain, plain_bytes) = create_and_save(&mut a, &dir, &["scan.tif"], "scan.pdf");
    assert!(plain.get("georeferencing").is_none(), "nothing to say about an ordinary TIFF: {plain}");

    let (created, bytes) = create_and_save(&mut a, &dir, &["utm.tif"], "utm.pdf");
    let geo = &created["georeferencing"];
    assert_eq!((geo[0]["file"].as_str(), geo[0]["page"].as_u64(), geo[0]["kept"].as_bool()), (Some("utm.tif"), Some(1), Some(false)), "{created}");
    assert!(geo[0]["reason"].as_str().is_some_and(|r| r.contains("projected")), "it says why: {created}");
    assert!(geo[0].get("bounds").is_none(), "{created}");
    // The image is on its page all the same, as an ordinary TIFF's is, in a file of the same version.
    assert_eq!(created["pages"].as_u64(), Some(1));
    assert_eq!(bytes[..8], plain_bytes[..8], "the header an ordinary TIFF gets");
    for saved in [bytes, plain_bytes] {
        let doc = Document::open(Arc::new(saved)).unwrap();
        assert!(!page(&doc, 0).contains(b"VP"), "no viewport");
    }
    let _ = std::fs::remove_dir_all(dir);
}
