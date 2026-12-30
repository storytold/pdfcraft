//! Georeferencing carried from a GeoTIFF onto the page that shows it.
//!
//! Reading follows OGC GeoTIFF 1.1 (OGC 19-008r4): the GeoKey directory (requirements 2.1 to
//! 2.16), the raster type (7.1 to 7.4), the model type (8.2 to 8.4), the geodetic keys (13, 16, 18,
//! 19 and 21), the tiepoint, pixel scale and transformation tags (9.1, 10.1 to 10.5, 11.1), and
//! Annexes B.2.2 (raster space) and B.6 (raster to model). The EPSG codes are those of the EPSG
//! registry. Writing follows ISO 32000-2:2020, 12.9 (viewports and measure dictionaries) and 12.10
//! (geospatial features).
//!
//! One case is carried: a geographic WGS 84 raster (EPSG:4326, in degrees from Greenwich) whose
//! pixels are areas, placed by one tiepoint and a pixel scale, north up, in a file that gives one
//! page. Everything else is named by [`GeoUnsupported`] and the image is placed as any other.
//! A vertical coordinate system (GeoKeys 4096 and above) says what the pixel values measure, not
//! where they are, and is not carried.

use std::collections::BTreeMap;

use craft_tiff::{Ifd, Value};
use pdfcraft_cos::{Dict, Object};

const MODEL_PIXEL_SCALE: u16 = 33550;
const MODEL_TIEPOINT: u16 = 33922;
const MODEL_TRANSFORMATION: u16 = 34264;
const GEO_KEY_DIRECTORY: u16 = 34735;
const GEO_DOUBLE_PARAMS: u16 = 34736;
const GEO_ASCII_PARAMS: u16 = 34737;

const GT_MODEL_TYPE: u16 = 1024;
const GT_RASTER_TYPE: u16 = 1025;
const GEODETIC_CRS: u16 = 2048;
const GEODETIC_DATUM: u16 = 2050;
const PRIME_MERIDIAN: u16 = 2051;
const ANGULAR_UNITS: u16 = 2054;
const ELLIPSOID: u16 = 2056;

const MODEL_PROJECTED: u16 = 1;
const MODEL_GEOGRAPHIC: u16 = 2;
const RASTER_PIXEL_IS_AREA: u16 = 1;
/// EPSG:4326, geographic WGS 84.
const WGS_84: u16 = 4326;
/// What EPSG:4326 implies, so a key that repeats it changes nothing: the WGS 84 datum and
/// ellipsoid, Greenwich, and degrees (EPSG 9102, or 9122, the same degree with its notation left
/// to the supplier).
const WGS_84_PARTS: [(u16, &[u16]); 4] = [(GEODETIC_DATUM, &[6326]), (PRIME_MERIDIAN, &[8901]), (ANGULAR_UNITS, &[9102, 9122]), (ELLIPSOID, &[7030])];

/// How far past ±90° or ±180° a corner may fall and still count as on the limit: adding a
/// raster's width to its west edge can overshoot 180° by a rounding step.
const DEGREE_SLACK: f64 = 1e-9;

/// Why a GeoTIFF's georeferencing was not carried into the PDF. The image is still placed, as an
/// ordinary one. `Display` completes "the georeferencing was not kept: …".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GeoUnsupported {
    /// The GeoKey directory, the tiepoint or the pixel scale cannot be read: a wrong type or
    /// length, an unknown directory version, a key repeated or pointing outside its values, a
    /// value that is not a number, a zero pixel scale, or an extent with no area.
    Malformed,
    /// The file places its pixels but does not say in which coordinate system: no GeoKey
    /// directory, or one without a model type or a geodetic coordinate system.
    MissingKeys,
    /// A projected coordinate system (UTM and the like).
    Projected,
    /// A geographic coordinate system other than WGS 84 in degrees from Greenwich, or a
    /// geocentric or user-defined one.
    OtherCrs,
    /// Pixels that are points (`RasterPixelIsPoint`), or an undefined raster type.
    RasterType,
    /// The TIFF `Orientation` tag turns or mirrors the image.
    Turned,
    /// A `ModelTransformationTag`: the raster may be rotated or sheared.
    Transformed,
    /// More than one tiepoint.
    SeveralTiepoints,
    /// No tiepoint or no pixel scale.
    NoPlacement,
    /// A negative pixel scale: south is up, or east and west are swapped.
    NotNorthUp,
    /// A corner outside ±90° of latitude or ±180° of longitude.
    OutOfRange,
    /// The file holds more than one image.
    SeveralImages,
    /// The image is drawn too thin on the page to have an area.
    TooThin,
}

impl std::fmt::Display for GeoUnsupported {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Malformed => "its GeoTIFF tags are damaged",
            Self::MissingKeys => "it does not say which coordinate system it uses",
            Self::Projected => "projected coordinate systems are not supported yet, only geographic WGS 84 (EPSG:4326)",
            Self::OtherCrs => "only geographic WGS 84 in degrees (EPSG:4326) is supported",
            Self::RasterType => "only rasters whose pixels are areas (RasterPixelIsArea) are supported",
            Self::Turned => "its Orientation tag turns the image",
            Self::Transformed => "rasters placed by a transformation matrix (rotated or sheared) are not supported",
            Self::SeveralTiepoints => "rasters placed by more than one tiepoint are not supported",
            Self::NoPlacement => "it has no tiepoint and pixel scale",
            Self::NotNorthUp => "only north-up rasters are supported",
            Self::OutOfRange => "its corners fall outside 90 degrees of latitude or 180 degrees of longitude",
            Self::SeveralImages => "the file holds more than one image",
            Self::TooThin => "the image is too thin on the page",
        })
    }
}

/// The ground a georeferenced page shows: the edges of its image in degrees of WGS 84 latitude
/// (`south`, `north`) and longitude (`west`, `east`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GeoExtent {
    pub south: f64,
    pub west: f64,
    pub north: f64,
    pub east: f64,
}

/// What Create did with the georeferencing of one GeoTIFF.
#[derive(Clone, Debug, PartialEq)]
pub struct Georeferencing {
    /// The file, as it was named to Create.
    pub name: String,
    /// The page of the new document, from 0, that shows the file's (first) image.
    pub page: usize,
    /// The ground the page is registered to, or why it is not registered.
    pub outcome: Result<GeoExtent, GeoUnsupported>,
}

/// Where a north-up raster lies: the longitude of its west edge and the latitude of its north
/// edge, and the degrees one pixel spans each way.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Raster {
    west: f64,
    north: f64,
    degrees_per_column: f64,
    degrees_per_row: f64,
}

impl Raster {
    /// The ground `columns` × `rows` pixels cover. Pixels are areas, so raster (0, 0) is the
    /// outer corner of the first pixel and (`columns`, `rows`) that of the last (Annex B.2.2).
    pub(crate) fn extent(&self, (columns, rows): (u32, u32)) -> Result<GeoExtent, GeoUnsupported> {
        let east = self.west + f64::from(columns) * self.degrees_per_column;
        let south = self.north - f64::from(rows) * self.degrees_per_row;
        if !(east.is_finite() && south.is_finite() && east > self.west && self.north > south) {
            return Err(GeoUnsupported::Malformed);
        }
        let (lat, lon) = (90.0 + DEGREE_SLACK, 180.0 + DEGREE_SLACK);
        if south < -lat || self.north > lat || self.west < -lon || east > lon {
            return Err(GeoUnsupported::OutOfRange);
        }
        let extent = GeoExtent {
            south: south.clamp(-90.0, 90.0),
            west: self.west.clamp(-180.0, 180.0),
            north: self.north.clamp(-90.0, 90.0),
            east: east.clamp(-180.0, 180.0),
        };
        if extent.east <= extent.west || extent.north <= extent.south {
            return Err(GeoUnsupported::Malformed);
        }
        Ok(extent)
    }
}

const GEO_TAGS: [u16; 6] = [GEO_KEY_DIRECTORY, MODEL_TIEPOINT, MODEL_PIXEL_SCALE, MODEL_TRANSFORMATION, GEO_DOUBLE_PARAMS, GEO_ASCII_PARAMS];

/// The georeferencing of the TIFF `bytes`: where its one page lies, or why that cannot be
/// carried. `None` for a TIFF without GeoTIFF tags, which is the ordinary case.
pub(crate) fn read(bytes: &[u8]) -> Option<Result<Raster, GeoUnsupported>> {
    let (order, bigtiff) = craft_tiff::Tiff::sniff(bytes)?;
    let info = craft_image_codecs::tiff_info(bytes).ok()?;
    // One directory at a time, without its children: the tags are the directory's own. All of
    // it, as far as the image codec takes a directory (65 535 entries): GeoTIFF tags have high
    // ids and come last, so a shorter walk would not see them and say nothing.
    let opts = craft_tiff::ParseOptions { follow_children: false, max_entries: usize::from(u16::MAX), ..Default::default() };
    let pages = info.pages.iter().filter(|p| super::tiff_is_page(p));
    let multiple = pages.clone().nth(1).is_some();
    for page in pages {
        // The tolerant decoder skips unreadable entries. Look for tag IDs in the original
        // directory first so even a single damaged GeoTIFF tag gets a report.
        let Ok(dir) = craft_tiff::directory_entries(bytes, page.ifd_offset, order, bigtiff, opts.max_entries) else { continue };
        let mut geo = dir
            .positions()
            .filter_map(|pos| {
                let tag = order.read_u16(bytes, pos)?;
                GEO_TAGS.iter().position(|&id| id == tag).map(|index| (index, pos))
            })
            .peekable();
        if geo.peek().is_none() {
            continue;
        }
        let damaged = Some(Err(GeoUnsupported::Malformed));
        if !info.complete || usize::try_from(dir.declared()) != Ok(dir.read()) {
            return damaged;
        }
        if multiple {
            return Some(Err(GeoUnsupported::SeveralImages));
        }
        let Ok((ifd, _)) = craft_tiff::parse_ifd_at(bytes, page.ifd_offset, order, 0, bigtiff, &opts) else { return damaged };
        let mut seen = [false; GEO_TAGS.len()];
        let mut ascii_bytes = 0;
        for (index, pos) in geo {
            let Some(span) = craft_tiff::entry_span(bytes, pos, order, bigtiff, 0) else { return damaged };
            // Even a readable span can be skipped if the decoder runs out of its value budget.
            if seen[index] || span.count == 0 || !ifd.contains(span.tag) {
                return damaged;
            }
            seen[index] = true;
            if span.tag == GEO_ASCII_PARAMS {
                if span.field_type != craft_tiff::FieldType::Ascii {
                    return damaged;
                }
                // Value::Ascii strips trailing NULs and replaces invalid UTF-8.
                ascii_bytes = span.len;
            }
        }
        return Some(placement(&ifd, ascii_bytes));
    }
    None
}

/// The short-valued GeoKeys of a directory, by key id; `None` for a key whose value is not one
/// short held in the directory itself.
fn geo_keys(ifd: &Ifd, ascii_bytes: u64) -> Result<BTreeMap<u16, Option<u16>>, GeoUnsupported> {
    let dir = match ifd.value(GEO_KEY_DIRECTORY) {
        None => return Err(GeoUnsupported::MissingKeys),
        Some(Value::Short(dir)) => dir,
        Some(_) => return Err(GeoUnsupported::Malformed),
    };
    // KeyDirectoryVersion 1, KeyRevision 1, MinorRevision 0 (GeoTIFF 1.0) or 1 (1.1), key count.
    let (Some(&[1, 1, 0 | 1, count]), Some(entries)) = (dir.get(..4), dir.get(4..)) else {
        return Err(GeoUnsupported::Malformed);
    };
    if entries.len() / 4 < usize::from(count) {
        return Err(GeoUnsupported::Malformed);
    }
    let doubles = match ifd.value(GEO_DOUBLE_PARAMS) {
        None => 0,
        Some(Value::Double(values)) => values.len(),
        Some(_) => return Err(GeoUnsupported::Malformed),
    };
    let mut keys = BTreeMap::new();
    for &[id, location, values, offset] in entries.as_chunks::<4>().0.iter().take(usize::from(count)) {
        let short = match location {
            0 => (values == 1).then_some(offset),
            GEO_DOUBLE_PARAMS if usize::from(offset).saturating_add(usize::from(values)) <= doubles => None,
            GEO_ASCII_PARAMS if values > 0 && u64::from(offset) + u64::from(values) <= ascii_bytes => None,
            _ => return Err(GeoUnsupported::Malformed),
        };
        if keys.insert(id, short).is_some() {
            return Err(GeoUnsupported::Malformed);
        }
    }
    Ok(keys)
}

/// Refuses every coordinate system and raster type but the one carried.
fn check_keys(keys: &BTreeMap<u16, Option<u16>>) -> Result<(), GeoUnsupported> {
    let short = |id: u16| match keys.get(&id) {
        None => Ok(None),
        Some(Some(value)) => Ok(Some(*value)),
        Some(None) => Err(GeoUnsupported::Malformed),
    };
    match short(GT_MODEL_TYPE)? {
        None => return Err(GeoUnsupported::MissingKeys),
        Some(MODEL_GEOGRAPHIC) => {}
        Some(MODEL_PROJECTED) => return Err(GeoUnsupported::Projected),
        Some(_) => return Err(GeoUnsupported::OtherCrs),
    }
    match short(GEODETIC_CRS)? {
        None => return Err(GeoUnsupported::MissingKeys),
        Some(WGS_84) => {}
        Some(_) => return Err(GeoUnsupported::OtherCrs),
    }
    for (id, implied) in WGS_84_PARTS {
        if short(id)?.is_some_and(|value| !implied.contains(&value)) {
            return Err(GeoUnsupported::OtherCrs);
        }
    }
    // Absent, the raster type is PixelIsArea (Annex B.2.2 calls it the default).
    match short(GT_RASTER_TYPE)? {
        None | Some(RASTER_PIXEL_IS_AREA) => Ok(()),
        Some(_) => Err(GeoUnsupported::RasterType),
    }
}

/// The doubles of `tag`, which must be of type DOUBLE and all finite.
fn doubles(ifd: &Ifd, tag: u16) -> Result<&[f64], GeoUnsupported> {
    match ifd.value(tag) {
        None => Err(GeoUnsupported::NoPlacement),
        Some(Value::Double(values)) if values.iter().all(|v| v.is_finite()) => Ok(values),
        Some(_) => Err(GeoUnsupported::Malformed),
    }
}

/// Where the raster of a georeferenced directory lies.
fn placement(ifd: &Ifd, ascii_bytes: u64) -> Result<Raster, GeoUnsupported> {
    check_keys(&geo_keys(ifd, ascii_bytes)?)?;
    // Create draws the stored rows as they are; a file that asks for them turned has no north-up
    // reading both it and its GeoTIFF tags agree on.
    if ifd.u64(craft_tiff::tags::ORIENTATION).is_some_and(|o| o != 1) {
        return Err(GeoUnsupported::Turned);
    }
    if ifd.contains(MODEL_TRANSFORMATION) {
        return Err(GeoUnsupported::Transformed);
    }
    // One tiepoint (I, J, K, X, Y, Z) and a scale (ScaleX, ScaleY, ScaleZ): raster (I, J) is at
    // longitude X and latitude Y, a column is ScaleX degrees east and a row ScaleY degrees
    // south (Annex B.6; requirement 10.4 for the direction of Y).
    let (tie, scale) = (doubles(ifd, MODEL_TIEPOINT)?, doubles(ifd, MODEL_PIXEL_SCALE)?);
    let &[i, j, _, x, y, _] = tie else {
        return Err(if tie.len() > 6 && tie.len() % 6 == 0 { GeoUnsupported::SeveralTiepoints } else { GeoUnsupported::Malformed });
    };
    let &[degrees_per_column, degrees_per_row, _] = scale else { return Err(GeoUnsupported::Malformed) };
    if degrees_per_column == 0.0 || degrees_per_row == 0.0 {
        return Err(GeoUnsupported::Malformed);
    }
    // A reversed axis is written as a negative scale (requirement 10.5).
    if degrees_per_column < 0.0 || degrees_per_row < 0.0 {
        return Err(GeoUnsupported::NotNorthUp);
    }
    let (west, north) = (x - i * degrees_per_column, y + j * degrees_per_row);
    if !(west.is_finite() && north.is_finite()) {
        return Err(GeoUnsupported::Malformed);
    }
    Ok(Raster { west, north, degrees_per_column, degrees_per_row })
}

fn numbers(values: &[f64]) -> Object {
    Object::Array(values.iter().map(|v| Object::Real(*v)).collect())
}

/// The corners of the unit square from the lower left, clockwise: where `/LPTS` puts the
/// points of `/GPTS`, and the `/Bounds` of the whole image.
const CORNERS: [f64; 8] = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0, 0.0];

/// The viewport that registers the image drawn over `[x0, y0, x1, y1]` of a page (default user
/// space) to `extent`; `Err` when the rectangle has no area.
///
/// The viewport's `/BBox` is the image's rectangle, and its geospatial measure dictionary pairs
/// the corners of that rectangle (`/LPTS`, in the unit square of the `/BBox`, with y up as in
/// user space) with their latitude and longitude, in that order (`/GPTS`). The first raster row
/// is the top of the image, so the unit square's upper corners are the north ones.
pub(crate) fn viewport([x0, y0, x1, y1]: [f64; 4], extent: &GeoExtent) -> Result<Dict, GeoUnsupported> {
    if !(x0.is_finite() && y0.is_finite() && x1.is_finite() && y1.is_finite() && x1 > x0 && y1 > y0) {
        return Err(GeoUnsupported::TooThin);
    }
    let mut gcs = Dict::new();
    gcs.set(b"Type".to_vec(), Object::name("GEOGCS"));
    gcs.set(b"EPSG".to_vec(), Object::Int(i64::from(WGS_84)));
    let mut measure = Dict::new();
    measure.set(b"Type".to_vec(), Object::name("Measure"));
    measure.set(b"Subtype".to_vec(), Object::name("GEO"));
    measure.set(b"Bounds".to_vec(), numbers(&CORNERS));
    measure.set(b"GCS".to_vec(), Object::Dict(gcs));
    measure.set(
        b"GPTS".to_vec(),
        numbers(&[extent.south, extent.west, extent.north, extent.west, extent.north, extent.east, extent.south, extent.east]),
    );
    measure.set(b"LPTS".to_vec(), numbers(&CORNERS));
    let mut viewport = Dict::new();
    viewport.set(b"Type".to_vec(), Object::name("Viewport"));
    viewport.set(b"BBox".to_vec(), numbers(&[x0, y0, x1, y1]));
    viewport.set(b"Measure".to_vec(), Object::Dict(measure));
    Ok(viewport)
}

#[cfg(test)]
#[path = "georef_tests.rs"]
mod tests;
