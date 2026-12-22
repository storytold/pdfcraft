//! `<Glyphs>` (§12): a run of text from one embedded font, written as a PDF Type0 font and
//! positioned glyph by glyph.

use craft_opc::Package;
use craft_xml::El;
use pdfcraft_cos::{Dict, Document};
use skrifa::{
    FontRef, MetadataProvider,
    instance::{LocationRef, Size},
};

use super::{
    brush::Brush,
    geom::{Point, num},
    resolve_part,
};

/// What a glyph run needs from the page being rendered.
pub struct Context<'a> {
    pub package: &'a Package,
    pub page: &'a str,
    pub doc: &'a mut Document,
    pub fonts: &'a mut Dict,
}

/// One glyph index entry of the `Indices` attribute (§12.1.3).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Entry {
    code_units: usize,
    glyph_count: usize,
    gid: Option<u16>,
    advance: Option<f64>,
    u_offset: f64,
    v_offset: f64,
}

/// A glyph placed on the page, with the text it stands for.
struct Placed {
    gid: skrifa::GlyphId,
    text: String,
    advance: f64,
    u_offset: f64,
    v_offset: f64,
}

/// A glyph run embeds at most this many glyphs (the PDF font mapping limit).
const MAX_GLYPHS: usize = 65_534;

/// Draw the `<Glyphs>` element `el` with the fill `brush`, appending to `content`.
pub fn draw(el: &El, brush: Option<&Brush>, ctx: &mut Context<'_>, content: &mut String) -> Result<(), String> {
    let Some(fill) = brush else {
        // "If the Fill property is not specified, the <Glyphs> element has no visible effect."
        return Ok(());
    };
    let em = super::brush::number(el, "FontRenderingEmSize")?.ok_or("a Glyphs element has no FontRenderingEmSize")?;
    let origin = Point::new(super::brush::number(el, "OriginX")?.unwrap_or(0.0), super::brush::number(el, "OriginY")?.unwrap_or(0.0));
    if !(em.is_finite() && em > 0.0) {
        return Ok(());
    }
    let sideways = el.attr_bool("IsSideways").unwrap_or(false);
    if sideways {
        return Err("<Glyphs IsSideways=\"true\"> (vertical text) isn't supported yet".into());
    }
    let bidi = el.attr("BidiLevel").and_then(|b| b.parse::<u32>().ok()).unwrap_or(0);
    let direction = if bidi % 2 == 1 { -1.0 } else { 1.0 };
    let simulation = el.attr("StyleSimulations").unwrap_or("None");
    let bold = matches!(simulation, "BoldSimulation" | "BoldItalicSimulation");
    let italic = matches!(simulation, "ItalicSimulation" | "BoldItalicSimulation");

    let uri = el.attr("FontUri").ok_or("a Glyphs element has no FontUri")?;
    let (target, face) = match uri.split_once('#') {
        Some((target, face)) => (target, Some(face)),
        None => (uri, None),
    };
    let part = resolve_part(ctx.package, ctx.page, target);
    let bytes = ctx.package.get(&part).ok_or_else(|| format!("the font part {part} is missing"))?;
    if face.is_some() {
        return Err(format!("{part}: TrueType collection fonts aren't supported yet"));
    }
    let obfuscated = ctx.package.content_types().of(&part).is_some_and(|t| t.to_ascii_lowercase().contains("obfuscated"))
        || part.to_ascii_lowercase().ends_with(".odttf")
        || part.to_ascii_lowercase().ends_with(".odttc");
    let font_bytes = if obfuscated { deobfuscate(&part, bytes)? } else { bytes.to_vec() };
    let font = FontRef::new(&font_bytes).map_err(|e| format!("{part}: not a font: {e}"))?;
    let metrics = font.metrics(Size::unscaled(), LocationRef::default());
    let upem = f64::from(metrics.units_per_em);
    if upem <= 0.0 {
        return Err(format!("{part}: the font has no units per em"));
    }
    let advances = font.glyph_metrics(Size::unscaled(), LocationRef::default());
    let charmap = font.charmap();

    let unicode = el.attr("UnicodeString").unwrap_or("");
    let unicode = unicode.strip_prefix("{}").unwrap_or(unicode);
    let text = Text::new(unicode);
    let entries = match el.attr("Indices") {
        Some(indices) if !indices.is_empty() => parse_indices(indices)?,
        _ => Vec::new(),
    };
    let mut placed = Vec::new();
    let mut cursor = 0usize;
    if entries.is_empty() {
        for (at, c) in text.iter() {
            if placed.len() >= MAX_GLYPHS {
                return Err("too many glyphs in one run".into());
            }
            let gid = charmap.map(c).unwrap_or_default();
            let advance = advance_of(&advances, gid, upem) + if bold { 2.0 } else { 0.0 };
            placed.push(Placed { gid, text: text.cluster(at, c.len_utf16()), advance, u_offset: 0.0, v_offset: 0.0 });
        }
    } else {
        let mut cluster_left = 0usize;
        let mut cluster_text = String::new();
        for entry in &entries {
            if placed.len() >= MAX_GLYPHS {
                return Err("too many glyphs in one run".into());
            }
            // The glyphs after the first of a cluster share its code units and text.
            let (cluster, first) = if cluster_left > 0 {
                cluster_left -= 1;
                (cluster_text.clone(), false)
            } else {
                let units = entry.code_units.max(1);
                let cluster = text.cluster(cursor, units);
                cursor = cursor.saturating_add(units);
                cluster_left = entry.glyph_count.saturating_sub(1);
                cluster_text = cluster.clone();
                (cluster, true)
            };
            let gid = match entry.gid {
                Some(gid) => skrifa::GlyphId::new(u32::from(gid)),
                None => cluster.chars().next().and_then(|c| charmap.map(c)).unwrap_or_default(),
            };
            let advance = entry.advance.unwrap_or_else(|| advance_of(&advances, gid, upem) + if bold { 2.0 } else { 0.0 });
            // The cluster's text is mapped once: the further glyphs of a many-to-one cluster
            // map to an empty string, so extraction does not repeat it.
            let mapped = if first { cluster } else { String::new() };
            placed.push(Placed { gid, text: mapped, advance, u_offset: entry.u_offset, v_offset: entry.v_offset });
        }
        for (at, c) in text.iter().skip_while(|(at, _)| *at < cursor) {
            if placed.len() >= MAX_GLYPHS {
                return Err("too many glyphs in one run".into());
            }
            let gid = charmap.map(c).unwrap_or_default();
            let advance = advance_of(&advances, gid, upem) + if bold { 2.0 } else { 0.0 };
            placed.push(Placed { gid, text: text.cluster(at, c.len_utf16()), advance, u_offset: 0.0, v_offset: 0.0 });
        }
    }
    if placed.is_empty() {
        return Ok(());
    }
    let mappings: Vec<(String, skrifa::GlyphId)> = placed.iter().map(|p| (p.text.clone(), p.gid)).collect();
    let family = pdfcraft_fonts::embedding::names(&font_bytes).map(|(family, _)| family).unwrap_or_else(|_| "XpsFont".into());
    let resource = pdfcraft_fonts::embedding::embed_mapping(ctx.doc, ctx.fonts, &font_bytes, &family, &mappings)?;

    // The colour: a solid brush paints the text; an image brush would need a pattern.
    let (rgb, alpha) = match fill {
        Brush::Solid(color) => (color.rgb, color.alpha),
        Brush::Image(_) => return Err("text filled with an image brush isn't supported yet".into()),
    };
    let _ = alpha; // the caller applies the combined opacity
    content.push_str("q\n");
    content.push_str(&format!("{} {} {} rg\n", num(rgb[0]), num(rgb[1]), num(rgb[2])));
    if bold {
        content.push_str(&format!("{} {} {} RG\n", num(rgb[0]), num(rgb[1]), num(rgb[2])));
        content.push_str(&format!("{} w\n2 Tr\n", num(0.02 * em)));
    }
    content.push_str(&format!("BT\n/{resource} {} Tf\n", num(em)));
    let skew = if italic { 0.363_970_331_2 } else { 0.0 }; // tan(20°)
    let mut x = origin.x;
    for (index, glyph) in placed.iter().enumerate() {
        if direction < 0.0 {
            x -= glyph.advance * em / 100.0;
        }
        let pen = Point::new(x + direction * glyph.u_offset * em / 100.0, origin.y - glyph.v_offset * em / 100.0);
        content.push_str(&format!("{} {} {} -1 {} {} Tm\n", num(1.0), num(0.0), num(skew), num(pen.x), num(pen.y)));
        let cid = u16::try_from(index.saturating_add(1)).map_err(|_| "too many glyphs in one run")?;
        content.push_str(&format!("<{cid:04X}> Tj\n"));
        if direction > 0.0 {
            x += glyph.advance * em / 100.0;
        }
    }
    content.push_str("ET\nQ\n");
    Ok(())
}

/// The run advance of `gid` in hundredths of an em (the hmtx advance scaled).
fn advance_of(advances: &skrifa::metrics::GlyphMetrics<'_>, gid: skrifa::GlyphId, upem: f64) -> f64 {
    let advance = f64::from(advances.advance_width(gid).unwrap_or(0.0));
    advance * 100.0 / upem
}

/// A font's `UnicodeString` as characters with their UTF-16 offsets.
struct Text {
    chars: Vec<(usize, char)>,
}

impl Text {
    fn new(text: &str) -> Text {
        let mut chars = Vec::new();
        let mut at = 0usize;
        for c in text.chars() {
            chars.push((at, c));
            at += c.len_utf16();
        }
        Text { chars }
    }

    fn iter(&self) -> impl Iterator<Item = (usize, char)> + '_ {
        self.chars.iter().copied()
    }

    /// The characters covering `len` UTF-16 code units from `start`.
    fn cluster(&self, start: usize, len: usize) -> String {
        let end = start.saturating_add(len);
        // The offsets are sorted, so only the cluster's own characters are visited.
        let first = self.chars.partition_point(|(at, _)| *at < start);
        self.chars.iter().skip(first).take_while(|(at, _)| *at < end).map(|(_, c)| *c).collect()
    }
}

/// Parse the `Indices` attribute (§12.1.3).
fn parse_indices(text: &str) -> Result<Vec<Entry>, String> {
    let mut entries = Vec::new();
    for entry in text.split(';') {
        entries.push(parse_entry(entry)?);
    }
    Ok(entries)
}

/// One glyph specification: `[ClusterMapping][GlyphIndex][,AdvanceWidth[,uOffset[,vOffset]]]`.
fn parse_entry(entry: &str) -> Result<Entry, String> {
    let entry = entry.trim();
    let mut out = Entry { code_units: 1, glyph_count: 1, ..Entry::default() };
    let rest = if let Some(inner) = entry.strip_prefix('(') {
        let (mapping, rest) = inner.split_once(')').ok_or_else(|| format!("unclosed cluster mapping in {entry:?}"))?;
        let (units, glyphs) = match mapping.split_once(':') {
            Some((units, glyphs)) => (units, Some(glyphs)),
            None => (mapping, None),
        };
        out.code_units = units.parse::<usize>().map_err(|_| format!("bad cluster mapping in {entry:?}"))?.max(1);
        if let Some(glyphs) = glyphs {
            out.glyph_count = glyphs.parse::<usize>().map_err(|_| format!("bad cluster mapping in {entry:?}"))?.max(1);
        }
        rest
    } else {
        entry
    };
    let mut fields = rest.split(',');
    let index = fields.next().unwrap_or("").trim();
    if !index.is_empty() {
        out.gid = Some(index.parse::<u16>().map_err(|_| format!("bad glyph index {index:?}"))?);
    }
    if let Some(advance) = fields.next().filter(|a| !a.trim().is_empty()) {
        out.advance = Some(advance.trim().parse::<f64>().map_err(|_| format!("bad advance {advance:?}"))?);
    }
    if let Some(u) = fields.next().filter(|u| !u.trim().is_empty()) {
        out.u_offset = u.trim().parse::<f64>().map_err(|_| format!("bad uOffset {u:?}"))?;
    }
    if let Some(v) = fields.next().filter(|v| !v.trim().is_empty()) {
        out.v_offset = v.trim().parse::<f64>().map_err(|_| format!("bad vOffset {v:?}"))?;
    }
    Ok(out)
}

/// Undo the embedded-font obfuscation of §9.1.7.3: the first 32 bytes are XORed with the
/// part-name GUID's bytes in reverse order, twice.
pub(super) fn deobfuscate(part: &str, bytes: &[u8]) -> Result<Vec<u8>, String> {
    let file = part.rsplit('/').next().unwrap_or(part);
    let stem = file.rsplit_once('.').map_or(file, |(stem, _)| stem);
    let digits: Vec<u8> = stem.chars().filter(|c| c.is_ascii_hexdigit()).map(|c| c.to_digit(16).unwrap_or(0) as u8).collect();
    if digits.len() != 32 {
        return Err(format!("{part}: the font part name is not a GUID"));
    }
    let mut guid = Vec::with_capacity(16);
    for [high, low] in digits.as_chunks::<2>().0 {
        guid.push((*high << 4) | *low);
    }
    guid.reverse();
    let mut out = bytes.to_vec();
    for (index, byte) in out.iter_mut().take(32).enumerate() {
        if let Some(key) = guid.get(index % guid.len()) {
            *byte ^= key;
        }
    }
    Ok(out)
}
