//! JPEG 2000 (`JPXDecode`) samples as a page reads them, for code that changes pixels and stores
//! them again (redaction). The caller pays for the decode first (`pdfcraft_cos::ImageBudget`).

use std::panic::{AssertUnwindSafe, catch_unwind};

use hayro_jpeg2000::{ColorSpace, DecodeSettings, Image};

/// A decoded JPEG 2000 image: 8-bit samples, interleaved, palette indices resolved.
pub struct JpxSamples {
    pub data: Vec<u8>,
    pub components: usize,
    /// The PDF device colour space the file states (`DeviceGray`, `DeviceRGB`, `DeviceCMYK`), or
    /// `None` for an ICC profile or a space PDF has no device name for.
    pub device: Option<&'static str>,
}

/// The samples of JPEG 2000 `data` if its header says it is `w` × `h` with one, three or four
/// components and no alpha channel (`/SMaskInData`). `None` for data that doesn't decode, another
/// size or component count, or alpha; the decoder panicking is `None` too where panics unwind, and
/// a build that aborts on panic (`wasm32-unknown-unknown`) can't catch one, so there it is always
/// `None`. `space_given`: the image
/// dictionary names a colour space, so a page ignores the file's colour data and draws a palette's
/// raw indices (ISO 32000-2 §8.9.5.1); an image with a palette (`pclr`) is then `None`, since the
/// samples here are the palette's colours, and so is one whose colour box (`colr`) names sYCC or
/// CIELab, since the decoder converts those samples.
pub fn decode_jpx(data: &[u8], w: usize, h: usize, space_given: bool) -> Option<JpxSamples> {
    if cfg!(panic = "abort") {
        return None;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let img = Image::new(data, &DecodeSettings::default()).ok()?;
        // The header has to give the size the caller checked, so nothing larger is allocated.
        if (usize::try_from(img.width()).ok()?, usize::try_from(img.height()).ok()?) != (w, h) || img.has_alpha() {
            return None;
        }
        let space = img.color_space();
        let components = usize::from(space.num_channels());
        // Checked before decoding: a codestream may declare up to 16384 components and every one
        // is decoded, though a palette box (`pclr`) gives the output its own count, so both are
        // checked, as is each component mapping (an allocation failure aborts, past `catch_unwind`).
        if !matches!(components, 1 | 3 | 4) || (header_fits(data, u64::try_from(w.checked_mul(h)?).ok()?)? && space_given) {
            return None;
        }
        let device = match space {
            ColorSpace::Gray => Some("DeviceGray"),
            ColorSpace::RGB => Some("DeviceRGB"),
            ColorSpace::CMYK => Some("DeviceCMYK"),
            _ => None,
        };
        let data = img.decode().ok()?;
        (data.len() == w.checked_mul(h)?.checked_mul(components)?).then_some(JpxSamples { data, components, device })
    }))
    .ok()?
}

/// Whether every codestream the decoder may decode in JPEG 2000 `data` has one, three or four
/// components (`Csiz`, ISO 15444-1 A.5.1): a raw codestream, or each top-level `jp2c` box of a JP2
/// file, and every component mapping (`cmap` in a `jp2h` box) at most four entries, since the
/// decoder makes a whole component for each before the output's size is checked. The boxes are read
/// by the decoder's rules: it reads them until one it can't and decodes the last `jp2c`, so all of
/// those are checked. Each codestream also has at most one tile for every 64 of the image's
/// `pixels`, since the decoder makes every tile before reading any (see [`tiles`]). `Some(palette)`
/// when they fit, `palette` telling whether a `jp2h` box holds a palette (`pclr`) or a colour box
/// the decoder converts, so its samples aren't the coded ones.
fn header_fits(data: &[u8], pixels: u64) -> Option<bool> {
    // SOC, then SIZ: its marker, Lsiz, Rsiz and eight 32-bit sizes before Csiz.
    let fits = |c: &[u8]| {
        c.starts_with(&[0xFF, 0x4F, 0xFF, 0x51])
            && matches!(c.get(40..42), Some([0, 1 | 3 | 4]))
            && tiles(c).is_some_and(|n| n <= pixels.div_ceil(64))
    };
    if data.starts_with(&[0xFF, 0x4F]) {
        return fits(data).then_some(false);
    }
    let (mut rest, mut any, mut palette) = (data, false, false);
    while !rest.is_empty() {
        // Bytes left that aren't a box are refused, not skipped: the decoder's own arithmetic may
        // still read one there (its XLBox wraps on a 32-bit target).
        let (kind, body, next) = jp2_box(rest)?;
        match kind {
            b"jp2c" if !fits(body) => return None,
            b"jp2c" => any = true,
            b"jp2h" => palette |= header_box(body)?,
            _ => {}
        }
        rest = next;
    }
    any.then_some(palette)
}

/// The boxes in a `jp2h` box: `Some(palette)` when each component mapping (`cmap`, four bytes an
/// entry, ISO 15444-1 I.5.3.5) and each palette (`pclr`, I.5.3.4) at most four entries or columns,
/// `palette` telling whether one is a `pclr`, or a `colr` naming sYCC (18) or CIELab (14) by
/// number (method 1, I.5.3.3): the decoder converts those two, with no setting to leave them.
fn header_box(mut rest: &[u8]) -> Option<bool> {
    let mut palette = false;
    while !rest.is_empty() {
        let (kind, body, next) = jp2_box(rest)?;
        // Without a `cmap` the decoder maps every palette column (`NPC`, after the 2-byte `NE`).
        if (kind == b"cmap" && body.len() / 4 > 4) || (kind == b"pclr" && body.get(2).is_none_or(|&n| n > 4)) {
            return None;
        }
        palette |= kind == b"pclr" || (kind == b"colr" && matches!(body, [1, _, _, 0, 0, 0, 14 | 18, ..]));
        rest = next;
    }
    Some(palette)
}

/// The tiles of codestream `c` by its SIZ (ISO 15444-1 B-5), `None` for a tile of no size or an
/// offset past the grid. They tile the reference grid, which subsampling makes up to 255 times the
/// image each way, and the decoder makes every one before reading any data, so a 16 × 16 image can
/// ask for millions.
fn tiles(c: &[u8]) -> Option<u64> {
    let at = |i: usize| Some(u64::from(u32::from_be_bytes(c.get(i..i + 4)?.try_into().ok()?)));
    // Xsiz less XTOsiz over XTsiz, and the same down.
    let along = |size: usize, offset: usize, tile: usize| Some(at(size)?.checked_sub(at(offset)?)?.div_ceil(at(tile).filter(|&t| t > 0)?));
    along(8, 32, 24)?.checked_mul(along(12, 36, 28)?)
}

/// The first box of `data`: its type, its contents and what follows it. `None` for one too short,
/// with a length below its header's, or past the end. Each box is at least 8
/// bytes, so a walk ends.
fn jp2_box(data: &[u8]) -> Option<(&[u8], &[u8], &[u8])> {
    let l_box = u32::from_be_bytes(data.get(..4)?.try_into().ok()?);
    let kind = data.get(4..8)?;
    let (start, len): (usize, usize) = match l_box {
        0 => (8, data.len().checked_sub(8)?),
        1 => (16, usize::try_from(u64::from_be_bytes(data.get(8..16)?.try_into().ok()?).checked_sub(16)?).ok()?),
        n => (8, usize::try_from(n.checked_sub(8)?).ok()?),
    };
    let end = start.checked_add(len)?;
    Some((kind, data.get(start..end)?, data.get(end..)?))
}

#[cfg(test)]
mod tests {
    /// A codestream's SOC and SIZ for a `grid` × `grid` reference grid of `tile` × `tile` tiles and
    /// three components.
    fn siz(grid: u32, tile: u32) -> Vec<u8> {
        let mut c = vec![0xFF, 0x4F, 0xFF, 0x51, 0, 0, 0, 0];
        for v in [grid, grid, 0, 0, tile, tile, 0, 0] {
            c.extend(v.to_be_bytes());
        }
        c.extend([0, 3]);
        c
    }

    /// The decoder makes every tile of the reference grid before reading any, and subsampling
    /// makes the grid larger than the image: a 16 × 16 image on a 4080 × 4080 grid of 1 × 1 tiles
    /// (subsampled 255 times each way) is refused, as is a tile of no size.
    #[test]
    fn a_tile_grid_past_the_image_is_refused() {
        assert_eq!(super::header_fits(&siz(16, 16), 16 * 16), Some(false), "one tile");
        assert_eq!(super::header_fits(&siz(4080, 1), 16 * 16), None, "16 646 400 tiles");
        assert_eq!(super::header_fits(&siz(16, 0), 16 * 16), None, "a tile of no size");
    }

    /// An image of five components (a JP2 file whose colour box names no space the decoder knows,
    /// so the decoder takes the codestream's count) is refused before its samples are allocated:
    /// only one, three and four have a device colour space.
    #[test]
    fn an_image_of_more_than_four_components_is_refused() {
        assert!(super::decode_jpx(include_bytes!("../tests/data/five-components.jp2"), 16, 16, false).is_none());
    }

    /// A palette of three columns over a codestream of five components is refused too: the
    /// palette sets the output's count, but all five components would be decoded.
    #[test]
    fn a_palette_over_more_than_four_components_is_refused() {
        assert!(super::decode_jpx(include_bytes!("../tests/data/palette-five-components.jp2"), 16, 16, false).is_none());
    }

    /// Every `jp2c` box is checked, since the decoder decodes the last: one that fits before one
    /// that doesn't is refused. A box the decoder can't read ends the walk, as it ends the decoder's.
    #[test]
    fn every_codestream_the_decoder_reads_is_checked() {
        let five = include_bytes!("../tests/data/palette-five-components.jp2");
        let at = five.windows(4).position(|w| w == b"jp2c").and_then(|t| t.checked_sub(4)).unwrap();
        let three = [&[0, 0, 0, 50][..], b"jp2c", &siz(1, 1)].concat();
        let mut both = five[..at].to_vec();
        both.extend(&three);
        assert!(super::header_fits(&both, 1).is_some(), "one codestream of three components fits");
        both.extend(&five[at..]);
        assert!(super::header_fits(&both, 1).is_none(), "a later one of five doesn't");
        assert!(super::header_fits(&[&[0, 0, 0, 5][..], b"jp2c", &three[8..]].concat(), 1).is_none(), "a length below the header's");
        assert!(super::header_fits(&three[..40], 1).is_none(), "a box past the end");
        assert!(super::header_fits(&[&three[..], &[0, 0, 0, 1]].concat(), 1).is_none(), "bytes after the last box");
    }

    /// A component mapping of more than four entries is refused before decoding, since the decoder
    /// makes a whole component for each; a palette in the header is reported, and so is a colour
    /// box of sYCC or CIELab, whose samples the decoder converts.
    #[test]
    fn a_component_mapping_past_four_entries_is_refused_and_a_palette_found() {
        let three = [&[0, 0, 0, 50][..], b"jp2c", &siz(1, 1)].concat();
        let jp2h = |kind: &[u8], body: &[u8]| {
            let child = [&u32::try_from(body.len() + 8).unwrap().to_be_bytes()[..], kind, body].concat();
            [&u32::try_from(child.len() + 8).unwrap().to_be_bytes()[..], b"jp2h", &child].concat()
        };
        let with = |header: Vec<u8>| [header, three.clone()].concat();
        let fits = |data: Vec<u8>| super::header_fits(&data, 1);
        assert_eq!(fits(with(jp2h(b"cmap", &[0; 16]))), Some(false), "four entries fit");
        assert_eq!(fits(with(jp2h(b"cmap", &[0; 20]))), None, "five don't");
        assert_eq!(fits(with(jp2h(b"pclr", &[0; 3]))), Some(true), "a palette is found");
        assert_eq!(fits(with(jp2h(b"pclr", &[0, 1, 5]))), None, "a palette of five columns isn't");
        assert_eq!(fits(with(jp2h(b"colr", &[1, 0, 0, 0, 0, 0, 16]))), Some(false), "sRGB samples are the coded ones");
        for converted in [14, 18] {
            assert_eq!(fits(with(jp2h(b"colr", &[1, 0, 0, 0, 0, 0, converted]))), Some(true), "colour space {converted}");
        }
    }
}
